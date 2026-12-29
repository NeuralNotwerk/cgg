//! Class identity for the inheritance pass: which declared class a base
//! written in a class header names.
//!
//! [`crate::dispatch::ClassHierarchy`] keys classes by bare name, so two
//! unrelated `Shape`s in different packages, namespaces or modules share
//! one node and each other's subclasses. That over-approximation is what
//! dead-code wants from its own hierarchy queries, but it makes
//! [`crate::dispatch::inheritance_fanout`] link `a.Shape.draw` to an
//! unrelated `b.Circle.draw`. This module keys a class by where it is
//! declared and resolves each base as the language would, through the
//! declaring file's scopes and imports.
//!
//! The narrowing is one-sided. A base the source settles (a nested or
//! inherited member type, an import, the same package, namespace or
//! file) binds the class it names; one that names a type outside the
//! tree binds nothing; one this module cannot place keeps the old
//! reading, every declared class of that bare name. Java alone treats an
//! unplaced *simple* name as outside the tree, because Java's rules
//! leave it nowhere else to come from.
//!
//! Three name spaces, by language ([`space`]):
//!
//! * dotted — Java, Kotlin, Groovy, C#, Scala, PHP, Ruby: a class is its
//!   package/namespace path plus its owner path (`a.Outer.Inner`). The
//!   qualified names of the first four already carry the package; Scala
//!   and PHP add the package or namespace their files declare; Ruby's
//!   `A::B::C` is its lexical path.
//! * module — TypeScript, JavaScript, Python, Dart, Solidity: a class is
//!   its file plus its owner path; imports name files.
//! * bare — Swift: one module per build target, which only a SwiftPM
//!   manifest records ([`crate::swift_modules`]), and no import narrower
//!   than a module. Keyed by bare name, but for a base qualified by a module
//!   outside the tree.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::OnceLock;

use cgg_core::FileFacts;
use cgg_core::ids::FileId;
use cgg_lang::plugins::MIXED_BASE as MIXED;

use crate::dispatch::{CLASS_RECORDS_ARE_EXACT, INHERITANCE_LANGS, type_stem};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Space {
    Dotted,
    Module,
    Bare,
}

/// How `language` names a class across the tree (see the module docs).
pub(crate) fn space(language: &str) -> Space {
    match language {
        "java" | "apex" | "kotlin" | "groovy" | "csharp" | "scala" | "php" | "ruby" => {
            Space::Dotted
        }
        "typescript" | "javascript" | "python" | "dart" | "solidity" => Space::Module,
        _ => Space::Bare,
    }
}

/// What an imported name refers to.
#[derive(Clone, Debug)]
enum Target {
    /// A dotted type path (`a.b.Shape`).
    Path(String),
    /// A name in a module (`name: Some`) or the module itself (`None`).
    Module { spec: String, name: Option<String> },
}

impl Target {
    fn is_module(&self, of: &str, named: Option<&str>) -> bool {
        matches!(self, Target::Module { spec, name }
            if spec == of && name.as_deref() == named)
    }
}

/// The name context of one file.
struct FileNames {
    language: String,
    /// The file's index in `facts`.
    idx: usize,
    /// The file's path, `/`-separated.
    path: String,
    /// Python: the module prefix every qualified name in the file starts
    /// with (`shape.`).
    qn_prefix: String,
    /// C#: the file-scoped namespace (`namespace A.B;`), which the
    /// plugin's qualified names leave out.
    file_namespace: String,
    /// The namespaces the file declares (Java/Kotlin/C# `packages`, the
    /// Scala package, the PHP namespace), dotted.
    namespaces: Vec<String>,
    /// Imported simple name -> what it names.
    singles: HashMap<String, Target>,
    /// On-demand imports: dotted packages (`import a.*`, `using A;`) or
    /// modules imported whole (Dart, Solidity, Python `from m import *`).
    wildcards: Vec<String>,
    /// C#: the namespaces the project opens in every file.
    implicit: Vec<String>,
    /// Python `import a.b` with no alias: names reachable as `a.b.X`.
    plain_modules: Vec<String>,
    /// Dart: the libraries the file hands on (`export 'x.dart'`).
    exports: Vec<String>,
    /// JS/TS: what the module exports under a name that says where to
    /// look: another name of the file, or another module's.
    js_exports: HashMap<String, JsExport>,
    /// JS/TS: the modules whose every name it exports (`export * from`).
    js_stars: Vec<String>,
    /// Dart: the files that form one library with it (`part 'x.dart'`,
    /// `part of 'lib.dart'`), whose names and imports they share.
    parts: Vec<String>,
    /// Dart: `part of a.b;`, which names no file.
    unnamed_library: bool,
    /// Dart: the tree's files `exports` and `parts` name, and whether each
    /// path into the tree among them was found.
    onward: (Vec<usize>, bool),
    /// Dart: [`Ctx::dart_reach`] and [`Ctx::dart_view`], read once: every
    /// name looked up in the file walks the same libraries.
    reach: OnceLock<(Vec<usize>, bool)>,
    view: OnceLock<DartView>,
}

/// What a JavaScript/TypeScript module exports under one name.
#[derive(Clone, Debug, PartialEq, Eq)]
enum JsExport {
    /// A name of the module (`export { A as B }`, `export default A`).
    Own(String),
    /// A name of another module (`export { A } from './a'`), or that module
    /// itself (`export * as ns from './a'`).
    Module { spec: String, name: Option<String> },
    /// A value no name says (`export default make()`), or two at once.
    Unread,
}

/// The name an ES module's default export goes by.
const DEFAULT: &str = "default";

/// Whether a JS/TS specifier says by itself that it names a module of the
/// tree. A default import brings no name to tell a dependency (`events`)
/// from a file of the tree called the same.
fn is_js_path(spec: &str) -> bool {
    spec.starts_with(['.', '/']) || spec.starts_with("@/") || spec.starts_with("~/")
}

/// Where a Dart file looks a name up.
struct DartView {
    /// The files of its library.
    library: Vec<usize>,
    /// What those import from the tree.
    imported: Vec<usize>,
    /// Whether every file named on the way was found.
    known: bool,
}

fn last_segment(path: &str) -> &str {
    path.rsplit(['.', '\\', '/']).next().unwrap_or(path)
}

fn dotted(path: &str) -> String {
    path.trim()
        .trim_start_matches('\\')
        .replace("::", ".")
        .replace('\\', ".")
}

/// `X as Y` -> (`X`, `Y`); `X` -> (`X`, `X`).
fn split_alias(alias: &str) -> (&str, &str) {
    match alias.split_once(" as ") {
        Some((orig, local)) => (orig.trim(), local.trim()),
        None => (alias.trim(), alias.trim()),
    }
}

impl FileNames {
    fn of(idx: usize, f: &FileFacts) -> Self {
        let mut names = FileNames {
            language: f.language.clone(),
            idx,
            // Inside the tree: a module path must not be completed by a
            // directory the tree sits in.
            path: f.path_in_tree().replace('\\', "/"),
            qn_prefix: String::new(),
            file_namespace: String::new(),
            namespaces: Vec::new(),
            singles: HashMap::new(),
            wildcards: Vec::new(),
            implicit: f.implicit_usings.clone(),
            plain_modules: Vec::new(),
            exports: Vec::new(),
            js_exports: HashMap::new(),
            js_stars: Vec::new(),
            parts: Vec::new(),
            unnamed_library: false,
            onward: (Vec::new(), true),
            reach: OnceLock::new(),
            view: OnceLock::new(),
        };
        match f.language.as_str() {
            "java" | "kotlin" | "csharp" => {
                names.namespaces = f.packages.iter().map(|p| dotted(p)).collect();
                // A C# block namespace heads every qualified name in it; a
                // file-scoped one heads none.
                if let [ns] = names.namespaces.as_slice()
                    && f.language == "csharp"
                {
                    let head = format!("{ns}.");
                    let qualified = f
                        .classes
                        .iter()
                        .map(|c| c.class_qn.as_str())
                        .chain(f.definitions.iter().map(|d| d.qualified_name.as_str()))
                        .any(|q| q.starts_with(&head));
                    if !qualified {
                        names.file_namespace = ns.clone();
                    }
                }
            }
            "python" => {
                let m = f.packages.first().map_or("", String::as_str);
                // The package of `p/__init__.py` is `p`, and its classes
                // are named `p.__init__.C`.
                let own = f.path.file_stem().is_some_and(|n| n == "__init__");
                names.qn_prefix = [m, if own { "__init__" } else { "" }]
                    .into_iter()
                    .filter(|p| !p.is_empty())
                    .map(|p| format!("{p}."))
                    .collect();
            }
            _ => {}
        }
        let js = matches!(f.language.as_str(), "javascript" | "typescript");
        // JS/TS names two functions import from two modules.
        let mut twice: Vec<String> = Vec::new();
        for imp in &f.imports {
            let path = imp.path.trim();
            if js && matches!(imp.kind.as_str(), "local-export" | "re-export") {
                names.js_export(path, &imp.alias);
                continue;
            }
            if path.is_empty() {
                continue;
            }
            match (f.language.as_str(), imp.kind.as_str()) {
                ("dart", "export") => names.exports.push(path.to_string()),
                ("dart", "part" | "part-of") => names.parts.push(path.to_string()),
                ("dart", "part-of-library") => names.unnamed_library = true,
                // `import static a.Outer.Inner;` brings a member type in too.
                ("java" | "groovy", "from-import") => {
                    if imp.alias == "*" {
                        names.wildcards.push(path.to_string());
                    } else if cgg_core::looks_like_type_name(&imp.alias) {
                        names
                            .singles
                            .entry(imp.alias.clone())
                            .or_insert_with(|| Target::Path(path.to_string()));
                    }
                }
                // The plugins record `import b.*` as path `b`, alias `b`:
                // a lowercase last segment is a package, not a type; after
                // `import a.Outer.*`, `Outer`'s member types are in view.
                ("java" | "kotlin" | "groovy", "import") => {
                    let path = path.trim_end_matches(".*");
                    let last = last_segment(path);
                    let star = f.star_imports.iter().any(|p| p == path);
                    let alias = match imp.alias.as_str() {
                        "" | "*" => last,
                        a => a,
                    };
                    if alias != last || cgg_core::looks_like_type_name(last) {
                        names
                            .singles
                            .insert(alias.to_string(), Target::Path(path.to_string()));
                    }
                    if star || !cgg_core::looks_like_type_name(last) {
                        names.wildcards.push(path.to_string());
                    }
                }
                ("csharp", "using") => {
                    if imp.alias.is_empty() {
                        names.wildcards.push(path.to_string());
                    } else {
                        names
                            .singles
                            .insert(imp.alias.clone(), Target::Path(dotted(path)));
                    }
                }
                ("scala", "scala-package") => names.namespaces = vec![path.to_string()],
                ("scala", "import") => names.scala_import(path, &imp.alias),
                ("php", "package") => {
                    let ns = dotted(path);
                    if !names.namespaces.contains(&ns) {
                        names.namespaces.push(ns);
                    }
                }
                ("php", "use") => {
                    let alias = if imp.alias.is_empty() {
                        last_segment(path)
                    } else {
                        imp.alias.as_str()
                    };
                    names
                        .singles
                        .insert(alias.to_string(), Target::Path(dotted(path)));
                }
                ("typescript" | "javascript" | "python", "from-import") => {
                    // One record may hold a whole list, parentheses and all.
                    for item in imp.alias.split(',') {
                        let item = item.trim().trim_matches(['(', ')']);
                        let (orig, local) = split_alias(item);
                        if local == "*" {
                            names.wildcards.push(path.to_string());
                        } else if !local.is_empty() {
                            let target = Target::Module {
                                spec: path.to_string(),
                                name: Some(orig.to_string()),
                            };
                            let had = names.singles.insert(local.to_string(), target);
                            if js && had.is_some_and(|t| !t.is_module(path, Some(orig))) {
                                twice.push(local.to_string());
                            }
                        }
                    }
                }
                (
                    "typescript" | "javascript" | "python" | "dart" | "solidity",
                    "import",
                ) => {
                    let mut path = path;
                    // `import a, b as c`: the alias is the last item's.
                    if f.language == "python"
                        && let Some((list, last)) = path.rsplit_once(',')
                    {
                        names.python_imports(list);
                        path = last.trim();
                    }
                    let alias = imp.alias.trim();
                    if !alias.is_empty() {
                        let target = Target::Module {
                            spec: path.to_string(),
                            name: None,
                        };
                        let had = names.singles.insert(alias.to_string(), target);
                        if js && had.is_some_and(|t| !t.is_module(path, None)) {
                            twice.push(alias.to_string());
                        }
                    } else if f.language == "python" {
                        names.plain_modules.push(path.to_string());
                    } else if matches!(f.language.as_str(), "dart" | "solidity") {
                        names.wildcards.push(path.to_string());
                    }
                }
                _ => {}
            }
        }
        for name in twice {
            names.singles.remove(&name);
        }
        names
    }

    /// A JS/TS export that names what it exports: `A`, `A as B`, `*`,
    /// `* as ns`, comma-joined. `path` is empty for the file's own.
    fn js_export(&mut self, path: &str, items: &str) {
        for item in items.split(',') {
            let (orig, name) = split_alias(item);
            if name == "*" {
                self.js_stars.push(path.to_string());
                continue;
            }
            if name.is_empty() {
                continue;
            }
            let export = if !path.is_empty() {
                JsExport::Module {
                    spec: path.to_string(),
                    name: (orig != "*").then(|| orig.to_string()),
                }
            } else if orig.starts_with('<') {
                JsExport::Unread
            } else {
                JsExport::Own(orig.to_string())
            };
            self.js_exports
                .entry(name.to_string())
                .and_modify(|e| {
                    if *e != export {
                        *e = JsExport::Unread;
                    }
                })
                .or_insert(export);
        }
    }

    /// The items of `import a, b.c as d`.
    fn python_imports(&mut self, list: &str) {
        for item in list.split(',') {
            let (module, local) = split_alias(item);
            if local == module {
                self.plain_modules.push(module.to_string());
            } else {
                self.singles.insert(
                    local.to_string(),
                    Target::Module {
                        spec: module.to_string(),
                        name: None,
                    },
                );
            }
        }
    }

    /// `import a.Shape`, `a.Shape` as `Sh`, `import b._`, `import b.*`.
    fn scala_import(&mut self, path: &str, alias: &str) {
        if let Some(pkg) = path.strip_suffix("._").or_else(|| path.strip_suffix(".*")) {
            self.wildcards.push(pkg.to_string());
            return;
        }
        let local = if alias.is_empty() {
            last_segment(path)
        } else {
            alias
        };
        self.singles
            .insert(local.to_string(), Target::Path(path.to_string()));
    }

    /// The namespace `owner` (a dotted key) is declared in: the longest
    /// of the file's namespaces it starts with. Groovy records none, so
    /// its package is the run of segments before the first type-like one.
    fn namespace_of(&self, owner: &str) -> String {
        if self.language == "groovy"
            || matches!(self.language.as_str(), "java" | "kotlin")
                && self.namespaces.is_empty()
        {
            let segs: Vec<&str> = owner.split('.').collect();
            let n = segs
                .iter()
                .position(|s| cgg_core::looks_like_type_name(s))
                .unwrap_or(0);
            return segs[..n].join(".");
        }
        self.namespaces
            .iter()
            .filter(|ns| {
                let rest = owner.strip_prefix(ns.as_str());
                rest.is_some_and(|rest| rest.starts_with('.'))
            })
            .max_by_key(|ns| ns.len())
            .cloned()
            .unwrap_or_default()
    }
}

/// One declared class: its key, and its bases as written with the file
/// they were written in.
struct RawBases {
    language: String,
    key: String,
    namespace: String,
    file: usize,
    written: Vec<String>,
}

/// Per-language tables.
#[derive(Default)]
struct LangTable {
    declared: HashSet<String>,
    by_stem: HashMap<String, Vec<String>>,
    bases: HashMap<String, Vec<String>>,
}

/// Every class the tree declares, keyed by where it is declared, with
/// its bases resolved to keys.
pub(crate) struct QualifiedHierarchy {
    langs: HashMap<String, LangTable>,
    /// (file, def start) -> the key of the def's owner class.
    def_keys: HashMap<(FileId, u32), String>,
    /// Java/C#: (file, def start) -> the resolved bases a method record
    /// carries beyond its class's (a Java anonymous class body's).
    method_bases: HashMap<(FileId, u32), Vec<String>>,
    /// The methods of anonymous class bodies.
    anonymous: HashSet<(FileId, u32)>,
    /// Those that take nothing from the class around them: a member of a
    /// recorded body ([`cgg_core::facts::AnonymousBody`]), or Java's.
    bodies: HashSet<(FileId, u32)>,
    #[allow(clippy::type_complexity)]
    memo: RefCell<HashMap<String, HashMap<String, Rc<Vec<String>>>>>,
}

/// The key of a class or def owner, from the qualified name the plugin
/// gave it. `None` when it does not look like a type.
///
/// `package`: the Scala package or PHP namespace the owner sits in, where
/// a file may declare several (`""`: the owner carries it already).
fn owner_key(names: &FileNames, owner: &str, package: Option<&str>) -> Option<String> {
    let owner = owner.split(['<', '[', '(']).next().unwrap_or(owner).trim();
    if owner.is_empty() {
        return None;
    }
    let key = match space(&names.language) {
        Space::Bare => type_stem(owner).to_string(),
        Space::Dotted => {
            let path = dotted(owner);
            match names.language.as_str() {
                "scala" => {
                    let pkg = package
                        .map(str::to_string)
                        .or_else(|| names.namespaces.first().cloned())
                        .unwrap_or_default();
                    if pkg.is_empty() || path.starts_with(&format!("{pkg}.")) {
                        path
                    } else {
                        format!("{pkg}.{path}")
                    }
                }
                "php" => match package {
                    Some(ns) if !ns.is_empty() => format!("{ns}.{path}"),
                    _ => path,
                },
                "csharp" if !names.file_namespace.is_empty() => {
                    format!("{}.{path}", names.file_namespace)
                }
                _ => path,
            }
        }
        Space::Module => {
            let path = dotted(owner);
            let path = path
                .strip_prefix(names.qn_prefix.as_str())
                .unwrap_or(&path)
                .to_string();
            format!("{}#{path}", names.idx)
        }
    };
    crate::dispatch::looks_like_type(&names.language, key_stem(&key)).then_some(key)
}

/// The bare class name of a key.
pub(crate) fn key_stem(key: &str) -> &str {
    key.rsplit(['.', '#']).next().unwrap_or(key)
}

/// A key's owner path, without a module key's file.
fn key_path(key: &str) -> &str {
    key.split_once('#').map_or(key, |(_, p)| p)
}

/// Enclosing scopes of a dotted path, longest first: `a.B.C` yields
/// `a.B`, then `a`.
fn enclosing(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('.').rev().map(move |(i, _)| &path[..i])
}

/// Files of the tree, indexed for module-specifier lookup.
#[derive(Default)]
struct ModuleIndex {
    /// (language, path without extension) -> files.
    exact: HashMap<(String, String), Vec<usize>>,
    /// (language, last path segment without extension) -> (file, path).
    by_last: HashMap<(String, String), Vec<(usize, String)>>,
}

const MODULE_EXTENSIONS: &[&str] = &[
    ".d.ts", ".tsx", ".ts", ".mts", ".cts", ".jsx", ".js", ".mjs", ".cjs", ".dart",
    ".sol", ".py", ".pyi",
];

fn strip_ext(p: &str) -> &str {
    for e in MODULE_EXTENSIONS {
        if let Some(s) = p.strip_suffix(e) {
            return s;
        }
    }
    p
}

fn parent_dir(p: &str) -> &str {
    p.rfind('/').map_or("", |i| &p[..i])
}

/// `a/./b/../c` -> `a/c`.
fn normalize(p: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let absolute = p.starts_with('/');
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|s| *s != "..") {
                    out.pop();
                } else if !absolute {
                    out.push("..");
                }
            }
            s => out.push(s),
        }
    }
    let joined = out.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

/// The last segment of a path; with its directory for a package's
/// `__init__`, a name every package has.
fn module_name(path: &str) -> &str {
    let dir = path.strip_suffix("/__init__").unwrap_or(path);
    dir.rfind('/').map_or(path, |i| &path[i + 1..])
}

impl ModuleIndex {
    fn add(&mut self, language: &str, idx: usize, path: &str) {
        let stem = strip_ext(path).to_string();
        let last = module_name(&stem).to_string();
        self.exact
            .entry((language.to_string(), stem.clone()))
            .or_default()
            .push(idx);
        // Jest's stand-in for the package `p`, `__mocks__/p.ts`, is no module
        // `p`.
        if parent_dir(&stem).ends_with("__mocks__") {
            return;
        }
        self.by_last
            .entry((language.to_string(), last))
            .or_default()
            .push((idx, stem));
    }

    fn exact(&self, language: &str, target: &str, out: &mut Vec<usize>) {
        if let Some(v) = self.exact.get(&(language.to_string(), target.to_string())) {
            out.extend(v);
        }
    }

    fn suffix(&self, language: &str, target: &str, out: &mut Vec<usize>) {
        let target = target.trim_matches('/');
        if target.is_empty() {
            return;
        }
        let last = module_name(target);
        if let Some(v) = self.by_last.get(&(language.to_string(), last.to_string())) {
            for (i, p) in v {
                if p.strip_suffix(target)
                    .is_some_and(|dir| dir.is_empty() || dir.ends_with('/'))
                {
                    out.push(*i);
                }
            }
        }
    }

    /// The files a module specifier written in `from` can name.
    fn files(&self, language: &str, from: &str, spec: &str) -> Vec<usize> {
        let spec = spec.trim().trim_matches(['"', '\'']);
        let mut out = Vec::new();
        if language == "python" {
            let dots = spec.chars().take_while(|c| *c == '.').count();
            let rest = spec[dots..].replace('.', "/");
            if dots > 0 {
                let mut base = parent_dir(from);
                for _ in 1..dots {
                    base = parent_dir(base);
                }
                let target = normalize(&if rest.is_empty() {
                    base.to_string()
                } else if base.is_empty() {
                    rest
                } else {
                    format!("{base}/{rest}")
                });
                self.exact(language, &target, &mut out);
                self.exact(language, &format!("{target}/__init__"), &mut out);
            } else {
                self.suffix(language, &rest, &mut out);
                self.suffix(language, &format!("{rest}/__init__"), &mut out);
            }
        } else {
            let spec = match spec.strip_prefix("package:") {
                // `package:app/a/shape.dart`: the path below the package.
                Some(rest) => rest.split_once('/').map_or(rest, |(_, p)| p),
                None => spec,
            };
            if spec.starts_with("./")
                || spec.starts_with("../")
                || spec == "."
                || spec == ".."
            {
                let target = normalize(&format!("{}/{spec}", parent_dir(from)));
                let target = strip_ext(&target);
                self.exact(language, target, &mut out);
                self.exact(language, &format!("{target}/index"), &mut out);
            } else {
                let s = spec
                    .trim_start_matches("@/")
                    .trim_start_matches("~/")
                    .trim_start_matches('/');
                let s = strip_ext(s);
                self.suffix(language, s, &mut out);
                self.suffix(language, &format!("{s}/index"), &mut out);
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// A written base without type arguments, constructor arguments or `?`.
fn clean_name(written: &str) -> &str {
    let clean = written
        .split(['<', '[', '('])
        .next()
        .unwrap_or(written)
        .trim();
    clean.trim_end_matches('?').trim()
}

fn dart_res(found: Vec<String>, known: bool) -> Res {
    if !found.is_empty() {
        Res::Found(found)
    } else if known {
        Res::External
    } else {
        Res::Unresolved
    }
}

/// Whether a Dart URI is a path into the tree rather than `dart:async` or
/// another package's library.
fn is_dart_path(uri: &str) -> bool {
    !uri.contains(':')
}

/// What resolving one base found.
enum Res {
    /// These declared classes.
    Found(Vec<String>),
    /// A type the tree does not declare.
    External,
    /// Nothing this module can place.
    Unresolved,
}

struct Ctx<'a> {
    table: &'a LangTable,
    modules: &'a ModuleIndex,
    /// Every file's names, by index: a package's `__init__.py` hands on
    /// what it imports.
    files: &'a [Option<FileNames>],
    /// The previous pass's bases, for inherited member types.
    prev: &'a HashMap<String, Vec<String>>,
}

impl Ctx<'_> {
    fn declared(&self, key: &str) -> bool {
        self.table.declared.contains(key)
    }

    fn ancestors(&self, key: &str) -> Vec<String> {
        walk(key, self.prev)
    }

    /// `prefix` names a type; complete it with `rest`, through the type's
    /// inherited member types if it does not declare `rest` itself.
    fn finish(&self, prefix: &str, rest: &[&str]) -> Option<String> {
        if rest.is_empty() {
            return self.declared(prefix).then(|| prefix.to_string());
        }
        let tail = rest.join(".");
        let full = format!("{prefix}.{tail}");
        if self.declared(&full) {
            return Some(full);
        }
        self.ancestors(prefix)
            .into_iter()
            .map(|a| format!("{a}.{tail}"))
            .find(|k| self.declared(k))
    }

    fn resolve_dotted(
        &self,
        names: &FileNames,
        owner: &str,
        ns: &str,
        written: &str,
    ) -> Res {
        let w = written.trim();
        let (absolute, w) = if let Some(r) = w.strip_prefix("global::") {
            (true, r)
        } else if let Some(r) = w.strip_prefix("::") {
            (true, r)
        } else if let Some(r) = w.strip_prefix('\\') {
            (true, r)
        } else if let Some(r) = w.strip_prefix("_root_.") {
            (true, r)
        } else {
            (false, w)
        };
        let w = dotted(w);
        let segs: Vec<&str> = w.split('.').map(str::trim).collect();
        if segs.iter().any(|s| s.is_empty()) {
            return Res::Unresolved;
        }
        if absolute {
            return if self.declared(&w) {
                Res::Found(vec![w])
            } else {
                Res::External
            };
        }
        let (head, rest) = (segs[0], &segs[1..]);
        let lang = names.language.as_str();
        // 1. Enclosing types, innermost first, and the member types they
        //    inherit. A class's own header sees its enclosing scopes, not
        //    its own members.
        for p in enclosing(owner).filter(|p| p.len() > ns.len()) {
            let k = format!("{p}.{head}");
            if self.declared(&k) {
                return self.found_or_unresolved(self.finish(&k, rest));
            }
            for a in self.ancestors(p) {
                let k = format!("{a}.{head}");
                if self.declared(&k) {
                    return self.found_or_unresolved(self.finish(&k, rest));
                }
            }
        }
        // 2. A single-name import.
        if let Some(Target::Path(t)) = names.singles.get(head) {
            if self.declared(t) {
                return self.found_or_unresolved(self.finish(t, rest));
            }
            let full = std::iter::once(t.as_str())
                .chain(rest.iter().copied())
                .collect::<Vec<_>>()
                .join(".");
            return if self.declared(&full) {
                Res::Found(vec![full])
            } else {
                Res::External
            };
        }
        // 3. The namespace: its own (Java, Kotlin, Groovy, Scala, PHP), or
        //    it and each enclosing one out to the global namespace (C#).
        let mut spaces: Vec<&str> = vec![ns];
        if lang == "csharp" {
            spaces.extend(enclosing(ns));
            if !ns.is_empty() {
                spaces.push("");
            }
        }
        for p in spaces {
            let k = if p.is_empty() {
                head.to_string()
            } else {
                format!("{p}.{head}")
            };
            if self.declared(&k) {
                return self.found_or_unresolved(self.finish(&k, rest));
            }
            if !rest.is_empty() {
                let k = if p.is_empty() {
                    w.clone()
                } else {
                    format!("{p}.{w}")
                };
                if self.declared(&k) {
                    return Res::Found(vec![k]);
                }
            }
        }
        // 4. On-demand imports: one that declares the name.
        let mut hits = names
            .wildcards
            .iter()
            .map(|p| format!("{p}.{head}"))
            .filter(|k| self.declared(k));
        if let Some(first) = hits.next() {
            // A block may repeat the import of the one around it.
            if hits.any(|k| k != first) {
                return Res::Unresolved;
            }
            return self.found_or_unresolved(self.finish(&first, rest));
        }
        // 5. Ruby's top level.
        if lang == "ruby" && self.declared(head) {
            return self.found_or_unresolved(self.finish(head, rest));
        }
        // 6. A fully qualified name.
        if rest.is_empty() {
            return Res::Unresolved;
        }
        if self.declared(&w) {
            return Res::Found(vec![w]);
        }
        if !cgg_core::looks_like_type_name(head) && lang != "ruby" {
            // A package path the tree does not declare.
            return Res::External;
        }
        Res::Unresolved
    }

    fn found_or_unresolved(&self, k: Option<String>) -> Res {
        match k {
            Some(k) => Res::Found(vec![k]),
            None => Res::Unresolved,
        }
    }

    fn in_files(&self, files: &[usize], path: &str) -> Vec<String> {
        files
            .iter()
            .map(|g| format!("{g}#{path}"))
            .filter(|k| self.declared(k))
            .collect()
    }

    /// Python: what the modules `files` import under `name` from other
    /// modules of the tree (`pkg/__init__.py`'s `from .shape import
    /// Shape`), completed by `rest`.
    fn handed_on(&self, files: &[usize], name: &str, rest: &[&str]) -> Vec<String> {
        let mut out = Vec::new();
        // Packages star-import each other: each file is read once for a name,
        // nearest first.
        let mut seen: HashSet<(usize, &str)> = HashSet::new();
        let mut frontier: Vec<(usize, &str)> = files.iter().map(|f| (*f, name)).collect();
        for _ in 0..5 {
            let mut next = Vec::new();
            for (file, name) in std::mem::take(&mut frontier) {
                if !seen.insert((file, name)) {
                    continue;
                }
                let Some(names) = self.files.get(file).and_then(|n| n.as_ref()) else {
                    continue;
                };
                let mut via: Vec<(&str, &str)> = Vec::new();
                match names.singles.get(name) {
                    Some(Target::Module {
                        spec,
                        name: Some(orig),
                    }) => via.push((spec, orig)),
                    Some(_) => {}
                    None => {
                        via.extend(names.wildcards.iter().map(|w| (w.as_str(), name)));
                    }
                }
                for (spec, orig) in via {
                    let named = self.modules.files(&names.language, &names.path, spec);
                    let tail = std::iter::once(orig)
                        .chain(rest.iter().copied())
                        .collect::<Vec<_>>()
                        .join(".");
                    let hits = self.in_files(&named, &tail);
                    if hits.is_empty() {
                        next.extend(named.into_iter().map(|f| (f, orig)));
                    }
                    out.extend(hits);
                }
            }
            frontier = next;
        }
        out.sort();
        out.dedup();
        out
    }

    /// JS/TS: the classes the modules `files` export as `path` (a name,
    /// then members of what it names), `export`s followed through the
    /// modules of the tree. Empty when some step is unread or they
    /// disagree.
    fn js_exported(&self, files: &[usize], path: &[&str]) -> Vec<String> {
        let found = self.js_exports(files, path, &mut Vec::new(), &|file, path| {
            self.declared(&format!("{file}#{path}"))
        });
        let mut out: Vec<String> =
            found.into_iter().map(|(f, p)| format!("{f}#{p}")).collect();
        out.sort();
        if out.len() > 1 { Vec::new() } else { out }
    }

    /// What `holds` takes, by file and path in it, of what the modules
    /// `files` export as `path`; `unread` gets the modules on the way that
    /// were not found.
    fn js_exports(
        &self,
        files: &[usize],
        path: &[&str],
        unread: &mut Vec<String>,
        holds: &dyn Fn(usize, &str) -> bool,
    ) -> Vec<(usize, String)> {
        type Step = (usize, Vec<String>);
        let owned = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut seen: HashSet<Step> = HashSet::new();
        let mut frontier: Vec<Step> = files.iter().map(|f| (*f, owned(path))).collect();
        let mut out: Vec<(usize, String)> = Vec::new();
        for _ in 0..8 {
            let mut next: Vec<Step> = Vec::new();
            for (file, path) in std::mem::take(&mut frontier) {
                let Some((name, rest)) = path.split_first() else {
                    continue;
                };
                if !seen.insert((file, path.clone())) {
                    continue;
                }
                let Some(names) = self.files.get(file).and_then(|n| n.as_ref()) else {
                    continue;
                };
                let mut to = |spec: &str, path: Vec<String>| {
                    let named = self.modules.files(&names.language, &names.path, spec);
                    if named.is_empty() {
                        unread.push(spec.to_string());
                    }
                    next.extend(named.into_iter().map(|f| (f, path.clone())));
                };
                let chain = |head: &str| {
                    let mut p = vec![head.to_string()];
                    p.extend_from_slice(rest);
                    p
                };
                // The file's own name for what it exports as `name`.
                let own = match names.js_exports.get(name) {
                    Some(JsExport::Unread) => return Vec::new(),
                    Some(JsExport::Module { spec, name }) => {
                        match name {
                            Some(n) => to(spec, chain(n)),
                            None => to(spec, rest.to_vec()),
                        }
                        continue;
                    }
                    Some(JsExport::Own(own)) => own,
                    None => name,
                };
                let there = chain(own).join(".");
                if holds(file, &there) {
                    out.push((file, there));
                    continue;
                }
                match names.singles.get(own) {
                    Some(Target::Module { spec, name }) => match name {
                        Some(n) => to(spec, chain(n)),
                        // `const A = require('./a'); module.exports = A;`
                        None if rest.is_empty() => to(spec, chain(DEFAULT)),
                        None => to(spec, rest.to_vec()),
                    },
                    // `export *` hands on every name but the default.
                    _ if own == name && name != DEFAULT => {
                        for spec in &names.js_stars {
                            to(spec, path.clone());
                        }
                    }
                    _ => {}
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        out.sort();
        out.dedup();
        out
    }

    /// Dart: `w` in the files of the library `names` is part of, then in
    /// what those import, `export`s followed. Outside the tree when every
    /// import could be read and none of the tree's declares it.
    fn resolve_dart(&self, names: &FileNames, w: &str) -> Res {
        let view = names.view.get_or_init(|| self.dart_view(names));
        let own = self.in_files(&view.library, w);
        if !own.is_empty() {
            return Res::Found(own);
        }
        let (found, all_read) = self.exported(&view.imported, w);
        dart_res(found, view.known && all_read)
    }

    fn dart_view(&self, names: &FileNames) -> DartView {
        let mut library = vec![names.idx];
        let mut known = !names.unnamed_library;
        let mut i = 0;
        while i < library.len() {
            if let Some(n) = self.files[library[i]].as_ref() {
                for p in &n.parts {
                    let files = self.modules.files("dart", &n.path, p);
                    // A generated part (`x.g.dart`) may be missing.
                    known &= !files.is_empty();
                    for f in files {
                        if !library.contains(&f) {
                            library.push(f);
                        }
                    }
                }
            }
            i += 1;
        }
        let mut imported: Vec<usize> = Vec::new();
        for n in library.iter().filter_map(|f| self.files[*f].as_ref()) {
            for spec in &n.wildcards {
                let files = self.modules.files("dart", &n.path, spec);
                known &= !files.is_empty() || !is_dart_path(spec);
                imported.extend(files);
            }
        }
        imported.sort_unstable();
        imported.dedup();
        DartView {
            library,
            imported,
            known,
        }
    }

    /// The files whose declarations the Dart library `file` offers, `export`s
    /// followed, sorted, and whether every file on the way was read.
    fn dart_reach(&self, file: usize) -> (Vec<usize>, bool) {
        let mut seen: HashSet<usize> = HashSet::new();
        let mut queue = vec![file];
        let mut known = true;
        while let Some(f) = queue.pop() {
            if !seen.insert(f) {
                continue;
            }
            if let Some(n) = self.files[f].as_ref() {
                known &= n.onward.1;
                queue.extend(&n.onward.0);
            }
        }
        let mut files: Vec<usize> = seen.into_iter().collect();
        files.sort_unstable();
        (files, known)
    }

    /// The declarations of `w` the Dart libraries `from` offer, `export`s
    /// followed, and whether every file on the way was read.
    fn exported(&self, from: &[usize], w: &str) -> (Vec<String>, bool) {
        let reaches: Vec<&(Vec<usize>, bool)> = from
            .iter()
            .filter_map(|f| {
                let n = self.files[*f].as_ref()?;
                Some(n.reach.get_or_init(|| self.dart_reach(*f)))
            })
            .collect();
        let known = reaches.iter().all(|(_, known)| *known);
        let named = self.table.by_stem.get(key_stem(w));
        let mut found: Vec<String> = named
            .into_iter()
            .flatten()
            .filter(|key| {
                key.split_once('#').is_some_and(|(file, path)| {
                    path == w
                        && file.parse::<usize>().is_ok_and(|file| {
                            reaches.iter().any(|(r, _)| r.binary_search(&file).is_ok())
                        })
                })
            })
            .cloned()
            .collect();
        found.sort();
        (found, known)
    }

    fn resolve_module(&self, names: &FileNames, owner: &str, written: &str) -> Res {
        let w = dotted(written);
        let segs: Vec<&str> = w.split('.').map(str::trim).collect();
        if segs.iter().any(|s| s.is_empty()) {
            return Res::Unresolved;
        }
        let lang = names.language.as_str();
        let js = matches!(lang, "javascript" | "typescript");
        let found = |v: Vec<String>| {
            if v.is_empty() {
                None
            } else {
                Some(Res::Found(v))
            }
        };
        // 1. The file itself, innermost scope first.
        let path = key_path(owner);
        for p in enclosing(path).chain(std::iter::once("")) {
            let k = if p.is_empty() {
                format!("{}#{w}", names.idx)
            } else {
                format!("{}#{p}.{w}", names.idx)
            };
            if self.declared(&k) {
                return Res::Found(vec![k]);
            }
        }
        let (head, rest) = (segs[0], &segs[1..]);
        let files = |spec: &str| self.modules.files(lang, &names.path, spec);
        // 2. An imported name, or a module imported under a name.
        match names.singles.get(head) {
            Some(Target::Module {
                spec,
                name: Some(orig),
            }) => {
                if js && orig == DEFAULT && !is_js_path(spec) {
                    // `#lib/base`, a path alias, when one file ends so.
                    return match spec.strip_prefix('#').map(files).as_deref() {
                        Some([one]) => found(self.js_exported(&[*one], &[DEFAULT]))
                            .unwrap_or(Res::Unresolved),
                        _ => Res::Unresolved,
                    };
                }
                let path: Vec<&str> = std::iter::once(orig.as_str())
                    .chain(rest.iter().copied())
                    .collect();
                let tail = path.join(".");
                let named = files(spec);
                if js {
                    let hits = self.js_exported(&named, &path);
                    if let Some(r) = found(hits) {
                        return r;
                    }
                }
                if let Some(r) = found(self.in_files(&named, &tail)) {
                    return r;
                }
                if lang == "python"
                    && let Some(r) = found(self.handed_on(&named, orig, rest))
                {
                    return r;
                }
                // Python `from pkg import mod`: a submodule.
                if lang == "python" && !rest.is_empty() {
                    let sub = if spec.ends_with('.') {
                        format!("{spec}{orig}")
                    } else {
                        format!("{spec}.{orig}")
                    };
                    if let Some(r) = found(self.in_files(&files(&sub), &rest.join("."))) {
                        return r;
                    }
                }
                return Res::Unresolved;
            }
            Some(Target::Module { spec, name: None }) if !rest.is_empty() => {
                if lang == "dart" {
                    let named = files(spec);
                    let known = !named.is_empty() || !is_dart_path(spec);
                    let (found, all_read) = self.exported(&named, &rest.join("."));
                    return dart_res(found, known && all_read);
                }
                if js && rest[0] == DEFAULT && !is_js_path(spec) {
                    return Res::Unresolved;
                }
                let named = files(spec);
                return found(self.in_files(&named, &rest.join(".")))
                    .or_else(|| found(self.js_exported(&named, rest)).filter(|_| js))
                    .unwrap_or(Res::Unresolved);
            }
            // `const Base = require('./base')`: what the module exports.
            Some(Target::Module { spec, name: None }) if js && is_js_path(spec) => {
                return found(self.js_exported(&files(spec), &[DEFAULT]))
                    .unwrap_or(Res::Unresolved);
            }
            _ => {}
        }
        // 3. Python `import a.b` then `a.b.X`.
        for m in &names.plain_modules {
            if let Some(tail) = w.strip_prefix(&format!("{m}.")) {
                if let Some(r) = found(self.in_files(&files(m), tail)) {
                    return r;
                }
            }
        }
        // 4. Modules imported whole.
        if lang == "dart" {
            return self.resolve_dart(names, &w);
        }
        let mut all = Vec::new();
        for spec in &names.wildcards {
            all.extend(self.in_files(&files(spec), &w));
        }
        all.sort();
        all.dedup();
        found(all).unwrap_or(Res::Unresolved)
    }

    /// Resolve `written`, a base of `owner`, to declared keys. The empty
    /// list means the base names no class of the tree.
    fn resolve(
        &self,
        names: &FileNames,
        owner: &str,
        ns: &str,
        written: &str,
        strict_java: bool,
    ) -> Vec<String> {
        let stem = type_stem(written);
        if !crate::dispatch::is_inheritable_base(&names.language, stem) {
            return Vec::new();
        }
        let clean = clean_name(written);
        let res = match space(&names.language) {
            Space::Bare => return vec![stem.to_string()],
            Space::Dotted => self.resolve_dotted(names, owner, ns, clean),
            Space::Module => self.resolve_module(names, owner, clean),
        };
        let mut out = match res {
            Res::Found(v) => v,
            Res::External => Vec::new(),
            Res::Unresolved => {
                // Java: a simple name nothing in view declares is a type
                // outside the tree (`java.lang`, an on-demand import of a
                // library package). Not an anonymous class body's base: it
                // may be a member type the enclosing anonymous class
                // inherits (`new SurfaceProducer() {…}` inside
                // `new TextureRegistry() {…}`), which is not read here.
                let simple = !dotted(clean).contains('.');
                if strict_java
                    && matches!(names.language.as_str(), "java" | "apex")
                    && simple
                {
                    return Vec::new();
                }
                self.fallback(&names.language, clean)
            }
        };
        // A class is not its own base, but an anonymous class body may
        // extend the class it stands in (`interface F { F X = new F() {…}; }`,
        // the body of an enum constant).
        if strict_java {
            out.retain(|k| k != owner);
        }
        out
    }

    /// Every declared class of the base's bare name; for a qualified
    /// base, those whose path ends with it when there are any.
    fn fallback(&self, language: &str, written: &str) -> Vec<String> {
        let w = dotted(written);
        let all = self
            .table
            .by_stem
            .get(type_stem(&w))
            .cloned()
            .unwrap_or_default();
        if space(language) == Space::Dotted && w.contains('.') {
            let suffix = format!(".{w}");
            let narrowed: Vec<String> = all
                .iter()
                .filter(|k| **k == w || k.ends_with(&suffix))
                .cloned()
                .collect();
            if !narrowed.is_empty() {
                return narrowed;
            }
        }
        all
    }
}

/// Ancestors of `start` over `bases`, breadth first, bounded (depth 8)
/// and cycle-safe, without `start` itself.
fn walk(start: &str, bases: &HashMap<String, Vec<String>>) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    let mut frontier: Vec<String> = bases.get(start).cloned().unwrap_or_default();
    for _ in 0..8 {
        if frontier.is_empty() {
            break;
        }
        let mut next = Vec::new();
        for t in frontier {
            if t == start || !seen.insert(t.clone()) {
                continue;
            }
            if let Some(parents) = bases.get(&t) {
                next.extend(parents.iter().cloned());
            }
            out.push(t);
        }
        frontier = next;
    }
    out
}

/// Whether the import of a name in a file (by its index in the facts)
/// names something outside the tree.
pub(crate) type ImportedFromOutside<'a> = &'a dyn Fn(usize, &str) -> bool;

/// Where a written base leads.
enum Base {
    /// The one declared class its scope settles (several for copies of a
    /// module).
    Class(Vec<String>),
    /// A type outside the tree: no class of the tree, whatever its name.
    Outside,
    /// Not settled: any declared class of the bare name.
    Open(Vec<String>),
}

/// The declared classes' bases, each with whether its scope settles it.
/// Unlike [`QualifiedHierarchy::ancestors`], a base the inheritance pass
/// ignores (`Protocol`, `Enum`) is kept: the tree may declare one.
pub(crate) struct BaseLinks {
    langs: HashMap<String, LangTable>,
    /// As [`QualifiedHierarchy`]'s.
    def_keys: HashMap<(FileId, u32), String>,
    /// The methods of Java's anonymous class bodies.
    anonymous: HashSet<(FileId, u32)>,
    /// language -> class key -> (base key, settled), in written order.
    links: HashMap<String, HashMap<String, Vec<(String, bool)>>>,
    /// Bases as written in a file that name a type outside the tree while
    /// the tree declares an unrelated class of that bare name.
    outside: HashMap<FileId, HashSet<String>>,
    /// JS/TS: a base as a file writes it, where the class it names is
    /// declared under another name.
    renamed: HashMap<FileId, HashMap<String, String>>,
    files: Vec<Option<FileNames>>,
    index_of: HashMap<FileId, usize>,
    modules: ModuleIndex,
}

/// What the scopes around a site make of a type name.
#[derive(Debug)]
pub(crate) enum Placed {
    /// These classes of the tree.
    Classes(Vec<String>),
    /// A type the tree does not declare.
    Elsewhere,
    /// Nothing they settle.
    Unknown,
}

/// How an inherited member's class relates to the class it is called on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kinship {
    /// Every base on the way is settled by the scope that wrote it.
    Ancestor,
    /// Reached only through a base that is not.
    Perhaps,
    /// Not an ancestor.
    Unrelated,
}

/// The languages [`BaseLinks`] reads the bases of.
pub(crate) fn links_bases(language: &str) -> bool {
    space(language) != Space::Bare && language != "solidity"
}

/// Marks a base kept by bare name that names a type outside the tree while
/// the tree declares an unrelated class of that name: no lookup by name
/// finds it, and the chain is known to go on.
pub(crate) const OUTSIDE_BASE: char = '^';

/// The bases Swift files write by a module outside the tree
/// ([`crate::swift_modules::settle_bases`]).
fn swift_outside_bases(facts: &[FileFacts]) -> HashMap<FileId, HashSet<String>> {
    let mut out: HashMap<FileId, HashSet<String>> = HashMap::new();
    for f in facts.iter().filter(|f| f.language == "swift") {
        for v in &f.view_refs {
            if v.kind == cgg_lang::plugins::CLASS_BASES_KIND && v.detail.contains('.') {
                let bases = v.detail.lines().filter(|b| b.contains('.'));
                out.entry(f.file)
                    .or_default()
                    .extend(bases.map(str::to_string));
            }
        }
    }
    out
}

impl BaseLinks {
    /// [`BaseLinks::build`] over each file's own imports.
    pub(crate) fn read(
        facts: &[FileFacts],
        vocab: &crate::heads::WorkspaceVocab,
    ) -> Option<Self> {
        let heads: RefCell<HashMap<usize, crate::heads::FileHeads>> = Default::default();
        Self::build(facts, &|file, name| {
            heads
                .borrow_mut()
                .entry(file)
                .or_insert_with(|| crate::heads::FileHeads::build(&facts[file], vocab))
                .binding(name)
                .is_some_and(|(_, external, _)| external)
        })
    }

    /// `None` when no file is of a language it reads.
    pub(crate) fn build(
        facts: &[FileFacts],
        imported_from_outside: ImportedFromOutside<'_>,
    ) -> Option<Self> {
        let swift = swift_outside_bases(facts);
        if swift.is_empty() && !facts.iter().any(|f| links_bases(&f.language)) {
            return None;
        }
        let mut read = Read::of(facts, Some(imported_from_outside));
        read.outside.extend(swift);
        Some(BaseLinks {
            langs: read.langs,
            def_keys: read.def_keys,
            anonymous: read.anonymous,
            links: read.links,
            outside: read.outside,
            renamed: read.renamed,
            files: read.files,
            index_of: facts.iter().enumerate().map(|(i, f)| (f.file, i)).collect(),
            modules: read.modules,
        })
    }

    /// Whether `written`, a base some class of `file` declares, is a type
    /// outside the tree with an unrelated namesake in it.
    pub(crate) fn is_outside(&self, file: FileId, written: &str) -> bool {
        self.outside
            .get(&file)
            .is_some_and(|s| s.contains(written.trim()))
    }

    /// JS/TS: the name the base `written` in `file` is declared under, when
    /// it is another (`import W from './widget'`, `export { Widget as W }`).
    pub(crate) fn renamed(&self, file: FileId, written: &str) -> Option<&str> {
        let names = self.renamed.get(&file)?;
        names.get(written.trim()).map(String::as_str)
    }

    /// The name the class of the tree an import of `file` calls `written` is
    /// declared under (`use Db\Grammar as BaseGrammar`), or
    /// [`Self::renamed`]'s.
    pub(crate) fn alias_of(
        &self,
        language: &str,
        file: FileId,
        written: &str,
    ) -> Option<&str> {
        if let Some(name) = self.renamed(file, written) {
            return Some(name);
        }
        let names = self.files[*self.index_of.get(&file)?].as_ref()?;
        let Target::Path(p) = names.singles.get(clean_name(written))? else {
            return None;
        };
        let known = self.langs.get(language)?.declared.contains(p.as_str());
        known.then(|| last_segment(p))
    }

    /// What the type `written` in `file` is called where it is declared:
    /// an import may rename it (`import ext.Widget as W`).
    pub(crate) fn declared_name<'w>(&'w self, file: FileId, written: &'w str) -> &'w str {
        if let Some(name) = self.renamed(file, written) {
            return name;
        }
        self.index_of
            .get(&file)
            .and_then(|i| self.files[*i].as_ref())
            .and_then(|n| n.singles.get(clean_name(written)))
            .and_then(|t| match t {
                Target::Path(p) => Some(last_segment(p)),
                Target::Module { name, .. } => name.as_deref().filter(|n| *n != DEFAULT),
            })
            .unwrap_or_else(|| type_stem(written))
    }

    /// The key of the class owning the definition at `(file, start)`.
    pub(crate) fn def_key(&self, file: FileId, start: u32) -> Option<&str> {
        self.def_keys.get(&(file, start)).map(String::as_str)
    }

    /// The classes the type name `written` can mean at a site in `file`,
    /// inside the class `owner`: the one its scopes name, else every
    /// class of the bare name. `site` is the qualified name of the callable
    /// the site is in, whose own local classes come first.
    pub(crate) fn classes_named(
        &self,
        language: &str,
        file: FileId,
        owner: Option<&str>,
        site: &str,
        written: &str,
    ) -> Vec<String> {
        match self.place(language, file, owner, site, written) {
            Placed::Classes(v) => v,
            _ => self
                .langs
                .get(language)
                .and_then(|t| t.by_stem.get(type_stem(clean_name(written))))
                .cloned()
                .unwrap_or_default(),
        }
    }

    /// Whether the definition at `start` is a method of an anonymous class
    /// (Java's: other languages record no class to tell it by).
    pub(crate) fn in_anonymous_class(&self, file: FileId, start: u32) -> bool {
        self.anonymous.contains(&(file, start))
    }

    /// Whether one class of the tree has the path `written`, a type inside
    /// another (`Outer.Inner`), at the end of its own.
    pub(crate) fn sole_path(&self, language: &str, written: &str) -> bool {
        let w = clean_name(written);
        w.contains('.')
            && self.langs.get(language).is_some_and(|t| {
                let ends = |k: &&String| {
                    k.strip_suffix(w)
                        .is_some_and(|p| p.is_empty() || p.ends_with('.'))
                };
                t.by_stem
                    .get(type_stem(w))
                    .is_some_and(|v| v.iter().filter(ends).count() == 1)
            })
    }

    /// Where the scopes around a site lead the type name `written` (see
    /// [`Self::classes_named`]).
    pub(crate) fn place(
        &self,
        language: &str,
        file: FileId,
        owner: Option<&str>,
        site: &str,
        written: &str,
    ) -> Placed {
        let Some(table) = self.langs.get(language) else {
            return Placed::Unknown;
        };
        let ctx = Ctx {
            table,
            modules: &self.modules,
            files: &self.files,
            prev: &table.bases,
        };
        let w = clean_name(written);
        let Some(names) = self
            .index_of
            .get(&file)
            .and_then(|i| self.files[*i].as_ref())
        else {
            return Placed::Unknown;
        };
        // Code in a Kotlin class's own body belongs to the class's node.
        let owner = owner.or_else(|| table.declared.get(site).map(String::as_str));
        // A class's body sees its own members: read the name as if
        // written one level further in.
        let inner = match space(language) {
            Space::Module => owner_key(names, &format!("{site}.{}", type_stem(w)), None),
            _ => None,
        }
        .or_else(|| owner.map(|o| format!("{o}.{}", type_stem(w))));
        let ns = owner
            .map(|o| names.namespace_of(o))
            .unwrap_or_else(|| names.namespaces.first().cloned().unwrap_or_default());
        let placed = match space(language) {
            Space::Dotted => {
                ctx.resolve_dotted(names, inner.as_deref().unwrap_or(&ns), &ns, w)
            }
            _ => ctx.resolve_module(names, inner.as_deref().unwrap_or(""), w),
        };
        match placed {
            Res::Found(v) => Placed::Classes(v),
            // A member type an in-tree class inherits (`import p.Derived.C`)
            // is written through a class that does not declare it.
            Res::External
                if names.singles.get(w.split('.').next().unwrap_or(w)).is_some_and(
                    |t| matches!(t, Target::Path(p) if enclosing(p).any(|e| table.declared.contains(e))),
                ) =>
            {
                Placed::Unknown
            }
            Res::External => Placed::Elsewhere,
            // Java's rules leave a simple name nowhere else to come from.
            Res::Unresolved if language == "java" && !w.contains('.') => Placed::Elsewhere,
            // Groovy's `Map.Entry`: no class of the tree is a `Map`.
            Res::Unresolved
                if language == "groovy"
                    && w.split_once('.').is_some_and(|(head, _)| {
                        head.starts_with(char::is_uppercase)
                            && !self
                                .langs
                                .values()
                                .any(|t| t.by_stem.contains_key(head))
                    }) =>
            {
                Placed::Elsewhere
            }
            Res::Unresolved => Placed::Unknown,
        }
    }

    /// TypeScript: the module the import that binds `name` in the file at
    /// `file` names, and what it takes of it: a name, or none for the module
    /// itself.
    pub(crate) fn imported(
        &self,
        file: usize,
        name: &str,
    ) -> Option<(&str, Option<&str>)> {
        match self.files.get(file)?.as_ref()?.singles.get(name)? {
            Target::Module { spec, name } => Some((spec, name.as_deref())),
            Target::Path(_) => None,
        }
    }

    /// The modules of the tree `spec`, the default of which is asked for or
    /// not, can name in the file at `file`.
    pub(crate) fn modules(
        &self,
        language: &str,
        file: usize,
        spec: &str,
        name: Option<&str>,
    ) -> Vec<usize> {
        match self.files.get(file).and_then(|n| n.as_ref()) {
            Some(names) if name != Some(DEFAULT) || is_js_path(spec) => {
                self.modules.files(language, &names.path, spec)
            }
            _ => Vec::new(),
        }
    }

    /// The one place `holds` takes of what the modules `files` export as
    /// `path`, `export`s followed; `unread` gets the modules on the way that
    /// were not found.
    pub(crate) fn exported(
        &self,
        language: &str,
        files: &[usize],
        path: &[&str],
        unread: &mut Vec<String>,
        holds: &dyn Fn(usize, &str) -> bool,
    ) -> Option<(usize, String)> {
        let table = self.langs.get(language)?;
        let ctx = Ctx {
            table,
            modules: &self.modules,
            files: &self.files,
            prev: &table.bases,
        };
        let mut found = ctx.js_exports(files, path, unread, holds);
        (found.len() == 1).then(|| found.swap_remove(0))
    }

    /// Whether `key` is a class of `language`.
    pub(crate) fn declares(&self, language: &str, key: &str) -> bool {
        let table = self.langs.get(language);
        table.is_some_and(|t| t.declared.contains(key))
    }

    /// JS/TS: whether the class `key` is declared in `file`.
    pub(crate) fn is_of(&self, file: FileId, key: &str) -> bool {
        let at = key.split_once('#').and_then(|(at, _)| at.parse().ok());
        at.is_some() && self.index_of.get(&file).copied() == at
    }

    /// The class the file at `file` exports as `name`.
    pub(crate) fn class_exported(
        &self,
        language: &str,
        file: usize,
        name: &str,
    ) -> Option<String> {
        let table = self.langs.get(language)?;
        let holds = |file: usize, path: &str| {
            table.declared.contains(format!("{file}#{path}").as_str())
        };
        let (file, path) =
            self.exported(language, &[file], &[name], &mut Vec::new(), &holds)?;
        Some(format!("{file}#{path}"))
    }

    /// The nearest ancestor of `key` that `declares` takes, reached through
    /// settled bases alone.
    pub(crate) fn nearest_settled(
        &self,
        language: &str,
        key: &str,
        declares: impl Fn(&str) -> bool,
    ) -> Option<String> {
        let mut found = None;
        self.climb(language, key, |k, settled| {
            if settled && declares(k) {
                found = Some(k.to_string());
            }
            !settled || found.is_some()
        });
        found
    }

    /// Dart: [`Self::nearest_settled`] where `mixin M on Base` stands beside
    /// a superclass. `Base` says what `M` is applied to and is no base of
    /// `M`'s own: what the superclass derives from it comes first.
    pub(crate) fn nearest_applied(
        &self,
        key: &str,
        declares: impl Fn(&str) -> bool,
    ) -> Option<String> {
        let mut found: Vec<String> = Vec::new();
        self.climb("dart", key, |k, settled| {
            if settled && declares(k) {
                found.push(k.to_string());
            }
            !settled
        });
        let first = found.first()?;
        let direct = self.links.get("dart").and_then(|l| l.get(key));
        if direct.into_iter().flatten().any(|(b, _)| *b == *first) {
            return Some(found.swap_remove(0));
        }
        found.into_iter().reduce(|near, other| {
            match self.kinship("dart", &other, &near) {
                Kinship::Ancestor => other,
                _ => near,
            }
        })
    }

    /// How the class `ancestor` relates to the class `key`.
    pub(crate) fn kinship(&self, language: &str, key: &str, ancestor: &str) -> Kinship {
        if key == ancestor {
            return Kinship::Ancestor;
        }
        let mut best = Kinship::Unrelated;
        self.climb(language, key, |k, settled| {
            if k == ancestor {
                best = if settled {
                    Kinship::Ancestor
                } else {
                    Kinship::Perhaps
                };
                return true;
            }
            false
        });
        best
    }

    /// Visits the ancestors of `key`, nearest first and those reached
    /// through settled bases before the others, until `visit` returns
    /// `true`. Bounded (depth 8) and cycle-safe.
    pub(crate) fn climb(
        &self,
        language: &str,
        key: &str,
        mut visit: impl FnMut(&str, bool) -> bool,
    ) {
        let Some(links) = self.links.get(language) else {
            return;
        };
        let mut seen: HashSet<&str> = HashSet::from([key]);
        let mut open: Vec<&str> = Vec::new();
        for settled_only in [true, false] {
            let mut frontier: Vec<&str> = if settled_only {
                vec![key]
            } else {
                std::mem::take(&mut open)
            };
            for depth in 0..8 {
                let mut next: Vec<&str> = Vec::new();
                for t in frontier {
                    // The second round starts at the unsettled bases.
                    if !settled_only && depth == 0 {
                        if !seen.insert(t) {
                            continue;
                        }
                        if visit(t, false) {
                            return;
                        }
                    }
                    for (b, settled) in links.get(t).into_iter().flatten() {
                        if settled_only && !settled {
                            open.push(b);
                            continue;
                        }
                        if !seen.insert(b) {
                            continue;
                        }
                        if visit(b, settled_only) {
                            return;
                        }
                        next.push(b);
                    }
                }
                if next.is_empty() {
                    break;
                }
                frontier = next;
            }
        }
    }
}

/// Package and namespace paths, and type aliases, that decide whether an
/// unplaced base can be the tree's.
struct Surroundings {
    /// (language, every proper prefix of a declared class's path).
    scopes: HashMap<String, HashSet<String>>,
    /// (language, alias name).
    aliases: HashSet<(String, String)>,
}

impl Surroundings {
    fn read(
        facts: &[FileFacts],
        langs: &HashMap<String, LangTable>,
        files: &[Option<FileNames>],
    ) -> Self {
        let mut scopes: HashMap<String, HashSet<String>> = HashMap::new();
        // A namespace whose types have no member is declared all the same.
        for n in files.iter().flatten() {
            let set = scopes.entry(n.language.clone()).or_default();
            for ns in &n.namespaces {
                set.insert(ns.clone());
                set.extend(enclosing(ns).map(str::to_string));
            }
        }
        for (lang, table) in langs {
            if space(lang) != Space::Dotted {
                continue;
            }
            let set = scopes.entry(lang.clone()).or_default();
            for k in &table.declared {
                for p in enclosing(k) {
                    if !set.insert(p.to_string()) {
                        break;
                    }
                }
            }
        }
        let aliases = facts
            .iter()
            .flat_map(|f| {
                f.type_aliases
                    .iter()
                    .map(|a| (f.language.clone(), type_stem(&a.name).to_string()))
            })
            .collect();
        Surroundings { scopes, aliases }
    }

    fn has_scope(&self, language: &str, path: &str) -> bool {
        self.scopes.get(language).is_some_and(|s| s.contains(path))
    }

    /// Whether some scope's last name is `name`.
    fn has_segment(&self, language: &str, name: &str) -> bool {
        self.scopes
            .get(language)
            .is_some_and(|s| s.iter().any(|p| last_segment(p) == name))
    }

    /// Whether some JVM language of the tree declares the package `path`.
    fn has_package(&self, language: &str, path: &str) -> bool {
        if JVM.contains(&language) {
            JVM.iter().any(|l| self.has_scope(l, path))
        } else {
            self.has_scope(language, path)
        }
    }
}

/// Languages whose classes extend each other's.
const JVM: &[&str] = &["java", "kotlin", "groovy", "scala"];

impl Ctx<'_> {
    /// C#: whether the simple name `w`, which no scope of the site
    /// declares, is a type of a namespace the file opens and the tree does
    /// not declare (`using Microsoft.AspNetCore.Mvc;` and `: Controller`).
    fn used_from_outside(
        &self,
        around: &Surroundings,
        names: &FileNames,
        ns: &str,
        w: &str,
    ) -> bool {
        // `using Data;` in `App.Web` may mean `App.Data`.
        let relative = |p: &str| {
            std::iter::once(p.to_string())
                .chain(
                    std::iter::once(ns)
                        .chain(enclosing(ns))
                        .filter(|s| !s.is_empty())
                        .map(|s| format!("{s}.{p}")),
                )
                .collect::<Vec<_>>()
        };
        let opened: Vec<Vec<String>> =
            names.wildcards.iter().map(|p| relative(p)).collect();
        opened
            .iter()
            .any(|ps| !ps.iter().any(|p| around.has_scope("csharp", p)))
            && !opened
                .iter()
                .flatten()
                .chain(&names.implicit)
                .any(|p| self.declared(&format!("{p}.{w}")))
            && !around
                .aliases
                .contains(&("csharp".to_string(), w.to_string()))
    }

    /// Where `written`, a base `owner` declares, leads. `java_named` as
    /// [`Ctx::resolve`]'s `strict_java`.
    #[allow(clippy::too_many_arguments)]
    fn base(
        &self,
        langs: &HashMap<String, LangTable>,
        around: &Surroundings,
        imported_from_outside: ImportedFromOutside<'_>,
        names: &FileNames,
        owner: &str,
        ns: &str,
        written: &str,
        java_named: bool,
    ) -> Base {
        let lang = names.language.as_str();
        let clean = clean_name(written);
        let w = dotted(clean);
        let head = w.split('.').next().unwrap_or(&w);
        let simple = !w.contains('.');
        let placed = match space(lang) {
            Space::Bare => {
                return Base::Class(vec![type_stem(clean).to_string()]);
            }
            Space::Dotted => self.resolve_dotted(names, owner, ns, clean),
            Space::Module => self.resolve_module(names, owner, clean),
        };
        // A class of another JVM language is not this one's namesake.
        let other_jvm = |path: &str| {
            JVM.contains(&lang)
                && JVM.iter().any(|l| {
                    *l != lang && langs.get(*l).is_some_and(|t| t.declared.contains(path))
                })
        };
        let outside = match placed {
            Res::Found(v) => return Base::Class(v),
            // The whole path is written, in the import or in the base.
            Res::External => {
                let path = match names.singles.get(head) {
                    Some(Target::Path(t)) if simple => t.clone(),
                    Some(Target::Path(t)) => format!("{t}{}", &w[head.len()..]),
                    _ => w.clone(),
                };
                // A package of the tree may hold an alias or a generated
                // class.
                let scope = path.rsplit_once('.').map_or("", |(p, _)| p);
                matches!(lang, "java" | "dart")
                    || other_jvm(&path)
                    || !scope.is_empty() && !around.has_package(lang, scope)
                    || scope.is_empty() && lang == "php"
            }
            Res::Unresolved => {
                imported_from_outside(names.idx, head)
                    || std::iter::once(ns)
                        .chain(names.wildcards.iter().map(String::as_str))
                        .any(|p| {
                            other_jvm(&if p.is_empty() {
                                w.clone()
                            } else {
                                format!("{p}.{w}")
                            })
                        })
                    || match lang {
                        "java" => simple && java_named,
                        // The file's package, its imports and the default ones: a
                        // script has more of those than are listed.
                        "kotlin" => {
                            simple
                                && !names.path.ends_with(".kts")
                                && !around
                                    .aliases
                                    .contains(&(lang.to_string(), clean.to_string()))
                        }
                        // No fallback to the global namespace for a class name.
                        "php" => true,
                        "ruby" => {
                            !simple
                                && !self.declared(head)
                                && !around.has_scope(lang, head)
                        }
                        // `Lib.T` in `App.Core` may mean `App.Lib.T`.
                        "csharp" if !simple => !around.has_segment(lang, head),
                        // A nested class may name a member type the class
                        // around it inherits.
                        "csharp" => {
                            enclosing(owner).all(|p| p.len() <= ns.len())
                                && self.used_from_outside(around, names, ns, &w)
                        }
                        _ => false,
                    }
            }
        };
        if outside {
            Base::Outside
        } else {
            Base::Open(self.fallback(lang, clean))
        }
    }
}

/// One entry per base, where it first stood, settled when any mention is.
fn merge_settled(bases: &mut Vec<(String, bool)>) {
    if bases.len() < 2 {
        return;
    }
    let mut at: HashMap<String, usize> = HashMap::with_capacity(bases.len());
    let mut out: Vec<(String, bool)> = Vec::with_capacity(bases.len());
    for (k, settled) in bases.drain(..) {
        match at.get(&k) {
            Some(i) => out[*i].1 |= settled,
            None => {
                at.insert(k.clone(), out.len());
                out.push((k, settled));
            }
        }
    }
    *bases = out;
}

/// What one read of the facts gives [`QualifiedHierarchy`] and
/// [`BaseLinks`].
struct Read {
    langs: HashMap<String, LangTable>,
    def_keys: HashMap<(FileId, u32), String>,
    method_bases: HashMap<(FileId, u32), Vec<String>>,
    /// The methods of anonymous class bodies, as the bases a method record
    /// carries tell them.
    anonymous: HashSet<(FileId, u32)>,
    /// The members of the recorded bodies
    /// ([`cgg_core::facts::AnonymousBody`]).
    bodies: HashSet<(FileId, u32)>,
    links: HashMap<String, HashMap<String, Vec<(String, bool)>>>,
    outside: HashMap<FileId, HashSet<String>>,
    /// JS/TS: a base as a file writes it, where the class it names is
    /// declared under another name.
    renamed: HashMap<FileId, HashMap<String, String>>,
    files: Vec<Option<FileNames>>,
    modules: ModuleIndex,
}

impl Read {
    /// `links` and `outside` only with `links_for`.
    fn of(facts: &[FileFacts], links_for: Option<ImportedFromOutside<'_>>) -> Self {
        let mut langs: HashMap<String, LangTable> = HashMap::new();
        let mut def_keys: HashMap<(FileId, u32), String> = HashMap::new();
        let mut modules = ModuleIndex::default();
        let mut raws: Vec<RawBases> = Vec::new();
        // (file, def start, owner key, namespace, file index, bases,
        // whether the class record of the owner writes those bases).
        type MethodRaw = (FileId, u32, String, String, usize, Vec<String>, bool);
        let mut method_raws: Vec<MethodRaw> = Vec::new();
        // The same of a recorded body's members; the owner key is empty at
        // the top level.
        type BodyRaw<'a> = (FileId, u32, String, String, usize, &'a [String]);
        let mut body_raws: Vec<BodyRaw> = Vec::new();
        let mut all_names: Vec<Option<FileNames>> = Vec::with_capacity(facts.len());

        for (idx, f) in facts.iter().enumerate() {
            // Objective-C classes and protocols, from `.m`/`.mm` files and
            // from the `.h` headers the C and C++ plugins read. Keyed by
            // bare name (one namespace per program).
            let objc = crate::dispatch::objc_class_records(f);
            if !objc.is_empty() {
                let table = langs.entry("objc".to_string()).or_default();
                for (class, written) in objc {
                    let key = type_stem(&class).to_string();
                    if key.is_empty() {
                        continue;
                    }
                    if table.declared.insert(key.clone()) {
                        table
                            .by_stem
                            .entry(key_stem(&key).to_string())
                            .or_default()
                            .push(key.clone());
                    }
                    raws.push(RawBases {
                        language: "objc".to_string(),
                        namespace: String::new(),
                        key,
                        file: idx,
                        written,
                    });
                }
            }
            if f.language == "objc" {
                for (start, proto) in crate::dispatch::objc_protocol_members(f) {
                    def_keys.insert((f.file, start), proto.to_string());
                }
            }
            if !INHERITANCE_LANGS.contains(&f.language.as_str()) {
                if raws.last().is_some_and(|r| r.file == idx) {
                    // A header: only its Objective-C relations are read.
                    let mut names = FileNames::of(idx, f);
                    names.language = "objc".to_string();
                    all_names.push(Some(names));
                } else {
                    all_names.push(None);
                }
                continue;
            }
            let names = FileNames::of(idx, f);
            if space(&f.language) == Space::Module {
                modules.add(&f.language, idx, &names.path);
            }
            let table = langs.entry(f.language.clone()).or_default();
            let declare = |table: &mut LangTable, key: &str| {
                if table.declared.insert(key.to_string()) {
                    table
                        .by_stem
                        .entry(key_stem(key).to_string())
                        .or_default()
                        .push(key.to_string());
                }
            };
            let exact = CLASS_RECORDS_ARE_EXACT.contains(&f.language.as_str());
            let mut recorded: HashMap<String, &Vec<String>> = HashMap::new();
            for c in &f.classes {
                if let Some(key) = owner_key(&names, &c.class_qn, None) {
                    declare(table, &key);
                    recorded.insert(key.clone(), &c.base_types);
                    raws.push(RawBases {
                        language: f.language.clone(),
                        namespace: names.namespace_of(&key),
                        key,
                        file: idx,
                        written: c.base_types.clone(),
                    });
                }
            }
            // JS/TS, Dart and Swift: a class without a member is recorded here
            // only.
            for v in &f.view_refs {
                if v.kind != cgg_lang::plugins::CLASS_BASES_KIND
                    || space(&f.language) != Space::Module && f.language != "swift"
                {
                    continue;
                }
                if let Some(key) = owner_key(&names, &v.name, None) {
                    declare(table, &key);
                    raws.push(RawBases {
                        language: f.language.clone(),
                        namespace: String::new(),
                        key,
                        file: idx,
                        // A computed base (a mixin call) names no class.
                        written: v
                            .detail
                            .lines()
                            .map(str::trim)
                            .filter(|b| {
                                !b.is_empty()
                                    && !b.trim_start_matches(MIXED).contains('(')
                            })
                            .map(str::to_string)
                            .collect(),
                    });
                }
            }
            // Scala records its types as spans, with their packages.
            let scala_spans: Vec<&cgg_core::TypeSpan> = if f.language == "scala" {
                f.type_spans
                    .iter()
                    .filter(|t| !t.name.is_empty() && t.kind != "anon")
                    .collect()
            } else {
                Vec::new()
            };
            let scala_bodies = cgg_core::nesting::NestedSpans::new(
                scala_spans
                    .iter()
                    .map(|t| (t.start_byte, t.end_byte))
                    .collect(),
            );
            for t in &scala_spans {
                if let Some(key) = owner_key(&names, &t.name, Some(&t.package)) {
                    declare(table, &key);
                    raws.push(RawBases {
                        language: f.language.clone(),
                        namespace: t.package.clone(),
                        key,
                        file: idx,
                        written: t.bases.clone(),
                    });
                }
            }
            let bodies: HashMap<u32, &[String]> = f
                .anonymous_bodies
                .iter()
                .flat_map(|b| b.members.iter().map(|m| (*m, b.bases.as_slice())))
                .collect();
            for d in &f.definitions {
                let body = bodies.get(&d.start_byte).copied();
                // A Spock feature's name can hold dots of its own.
                let quoted = d
                    .qualified_name
                    .strip_suffix(d.simple_name.as_str())
                    .filter(|_| d.simple_name.contains('.'))
                    .and_then(|q| q.strip_suffix('.'));
                let Some(prefix) = quoted.or_else(|| {
                    crate::names::split_last_segment(&d.qualified_name).map(|(p, _)| p)
                }) else {
                    if let Some(b) = body {
                        let ns = names.namespace_of("");
                        body_raws.push((f.file, d.start_byte, String::new(), ns, idx, b));
                    }
                    continue;
                };
                let php_namespace = (f.language == "php")
                    .then(|| dotted(crate::libscope::php_namespace_at(f, d.start_byte)));
                let package = if f.language == "scala" {
                    scala_bodies
                        .holding(d.start_byte)
                        .into_iter()
                        .map(|i| scala_spans[i as usize])
                        .min_by_key(|t| t.end_byte - t.start_byte)
                        .map(|t| t.package.as_str())
                } else {
                    php_namespace.as_deref()
                };
                let key = owner_key(&names, prefix, package);
                let ns = || match package {
                    Some(p) => p.to_string(),
                    None => names.namespace_of(key.as_deref().unwrap_or(prefix)),
                };
                if let Some(b) = body {
                    let key = key.clone().unwrap_or_default();
                    body_raws.push((f.file, d.start_byte, key, ns(), idx, b));
                }
                let Some(key) = &key else {
                    continue;
                };
                declare(table, key);
                def_keys.insert((f.file, d.start_byte), key.clone());
                // An unnamed class's bases are not those of the class it is
                // written in.
                if d.base_types.is_empty() || body == Some(&d.base_types[..]) && !exact {
                    continue;
                }
                let (key, ns) = (key.clone(), ns());
                if exact && recorded.contains_key(&key) {
                    // A body whose bases its owner's class record does not
                    // write is an anonymous class's.
                    let named = recorded.get(&key) == Some(&&d.base_types);
                    method_raws.push((
                        f.file,
                        d.start_byte,
                        key,
                        ns,
                        idx,
                        d.base_types.clone(),
                        named,
                    ));
                } else {
                    raws.push(RawBases {
                        language: f.language.clone(),
                        key,
                        namespace: ns,
                        file: idx,
                        written: d.base_types.clone(),
                    });
                }
            }
            all_names.push(Some(names));
        }

        for n in all_names
            .iter_mut()
            .flatten()
            .filter(|n| n.language == "dart")
        {
            let mut onward = (Vec::new(), true);
            for spec in n.exports.iter().chain(&n.parts) {
                let files = modules.files("dart", &n.path, spec);
                onward.1 &= !files.is_empty() || !is_dart_path(spec);
                onward.0.extend(files);
            }
            n.onward = onward;
        }
        // Every method of a class repeats its bases: read them once.
        {
            let mut seen: HashSet<(&str, usize, &str, &str, &[String])> = HashSet::new();
            let first: Vec<bool> = raws
                .iter()
                .map(|r| {
                    seen.insert((&r.language, r.file, &r.key, &r.namespace, &r.written))
                })
                .collect();
            let mut first = first.into_iter();
            raws.retain(|_| first.next().unwrap_or(true));
        }

        // Resolve every base; then again with the bases found, so a member
        // type inherited from a superclass (`class Leaf extends Node`,
        // `Node` nested in the enclosing class's base) resolves too.
        let empty: HashMap<String, Vec<String>> = HashMap::new();
        let mut prev: HashMap<String, HashMap<String, Vec<String>>> = HashMap::new();
        for _ in 0..3 {
            let mut next: HashMap<String, HashMap<String, Vec<String>>> = HashMap::new();
            for r in &raws {
                let Some(names) = all_names[r.file].as_ref() else {
                    continue;
                };
                let ctx = Ctx {
                    table: &langs[&r.language],
                    modules: &modules,
                    files: &all_names,
                    prev: prev.get(&r.language).unwrap_or(&empty),
                };
                let slot = next
                    .entry(r.language.clone())
                    .or_default()
                    .entry(r.key.clone())
                    .or_default();
                for w in &r.written {
                    let w = w.trim_start_matches(MIXED);
                    slot.extend(ctx.resolve(names, &r.key, &r.namespace, w, true));
                }
            }
            // Deduplicated here, not on the way in: a base settled by its
            // bare name alone (`X.Meta`) can stand for thousands of classes.
            for m in next.values_mut() {
                for v in m.values_mut() {
                    v.sort();
                    v.dedup();
                }
            }
            let done = next == prev;
            prev = next;
            if done {
                break;
            }
        }
        let mut links: HashMap<String, HashMap<String, Vec<(String, bool)>>> =
            HashMap::new();
        let mut outside: HashMap<FileId, HashSet<String>> = HashMap::new();
        let mut renamed: HashMap<FileId, HashMap<String, String>> = HashMap::new();
        if let Some(imported) = links_for {
            let around = Surroundings::read(facts, &langs, &all_names);
            // Two classes of one file can mean two types by one name.
            let mut inside: HashMap<FileId, HashSet<String>> = HashMap::new();
            let mut place = |file: usize, key: &str, ns: &str, w: &str, named: bool| {
                let names = all_names[file].as_ref()?;
                let lang = names.language.as_str();
                let table = langs.get(lang)?;
                // A name no class of the tree has, unless an import gives
                // it to one.
                let head = clean_name(w).split(['.', '\\', ':']).next()?;
                if !links_bases(lang)
                    || !table.by_stem.contains_key(type_stem(clean_name(w)))
                        && !names.singles.contains_key(head)
                {
                    return None;
                }
                let ctx = Ctx {
                    table,
                    modules: &modules,
                    files: &all_names,
                    prev: prev.get(lang).unwrap_or(&empty),
                };
                let (keys, settled) =
                    match ctx.base(&langs, &around, imported, names, key, ns, w, named) {
                        Base::Outside => {
                            outside
                                .entry(facts[file].file)
                                .or_default()
                                .insert(w.trim().to_string());
                            return None;
                        }
                        Base::Class(v) => {
                            if let [k] = v.as_slice()
                                && matches!(lang, "javascript" | "typescript")
                                && (key_stem(k) != type_stem(clean_name(w))
                                    || matches!(names.singles.get(clean_name(w)),
                                        Some(Target::Module { name: Some(n), .. })
                                            if n != key_stem(k)))
                            {
                                renamed.entry(facts[file].file).or_default().insert(
                                    w.trim().to_string(),
                                    key_stem(k).to_string(),
                                );
                            }
                            (v, true)
                        }
                        Base::Open(v) => (v, false),
                    };
                inside
                    .entry(facts[file].file)
                    .or_default()
                    .insert(w.trim().to_string());
                Some((keys, settled))
            };
            for r in &raws {
                for w in &r.written {
                    let base = w.trim_start_matches(MIXED);
                    let Some((keys, settled)) =
                        place(r.file, &r.key, &r.namespace, base, true)
                    else {
                        continue;
                    };
                    // The mixin may declare what the class it is handed does.
                    let settled = settled && base.len() == w.len();
                    let slot = links
                        .entry(r.language.clone())
                        .or_default()
                        .entry(r.key.clone())
                        .or_default();
                    slot.extend(
                        keys.into_iter()
                            .filter(|k| *k != r.key)
                            .map(|k| (k, settled)),
                    );
                }
            }
            links
                .values_mut()
                .flat_map(HashMap::values_mut)
                .for_each(merge_settled);
            for (_, _, key, ns, idx, written, named) in &method_raws {
                if !named {
                    for w in written {
                        place(*idx, key, ns, w, false);
                    }
                }
            }
            for (file, names) in &mut outside {
                if let Some(also) = inside.get(file) {
                    names.retain(|n| !also.contains(n));
                }
            }
        }
        let mut method_bases: HashMap<(FileId, u32), Vec<String>> = HashMap::new();
        let mut anonymous: HashSet<(FileId, u32)> = HashSet::new();
        for (file, start, key, ns, idx, written, named) in method_raws {
            if !named {
                anonymous.insert((file, start));
            }
            let Some(names) = all_names[idx].as_ref() else {
                continue;
            };
            let ctx = Ctx {
                table: &langs[&names.language],
                modules: &modules,
                files: &all_names,
                prev: prev.get(&names.language).unwrap_or(&empty),
            };
            let mut v: Vec<String> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for w in &written {
                for k in ctx.resolve(names, &key, &ns, w, named) {
                    if seen.insert(k.clone()) {
                        v.push(k);
                    }
                }
            }
            if !v.is_empty() {
                method_bases.insert((file, start), v);
            }
        }
        let mut bodies: HashSet<(FileId, u32)> = HashSet::new();
        for (file, start, key, ns, idx, written) in body_raws {
            bodies.insert((file, start));
            let Some(names) = all_names[idx].as_ref() else {
                continue;
            };
            let ctx = Ctx {
                table: &langs[&names.language],
                modules: &modules,
                files: &all_names,
                prev: prev.get(&names.language).unwrap_or(&empty),
            };
            let mut v: Vec<String> = Vec::new();
            for w in written {
                for k in ctx.resolve(names, &key, &ns, w, false) {
                    if !v.contains(&k) {
                        v.push(k);
                    }
                }
            }
            method_bases.insert((file, start), v);
        }
        for (lang, table) in langs.iter_mut() {
            if let Some(b) = prev.remove(lang) {
                table.bases = b;
            }
            for v in table.by_stem.values_mut() {
                v.sort();
            }
        }
        Read {
            langs,
            def_keys,
            method_bases,
            anonymous,
            bodies,
            links,
            outside,
            renamed,
            files: all_names,
            modules,
        }
    }
}

impl QualifiedHierarchy {
    /// Whether the definition at `start` is a method of an anonymous class
    /// body.
    pub(crate) fn in_anonymous_class(&self, file: FileId, start: u32) -> bool {
        self.anonymous.contains(&(file, start))
    }

    /// Whether it is and its class's bases are its own alone, not the class
    /// around it's too.
    pub(crate) fn has_own_bases(&self, file: FileId, start: u32) -> bool {
        self.bodies.contains(&(file, start))
    }

    pub(crate) fn build(facts: &[FileFacts]) -> Self {
        let read = Read::of(facts, None);
        let java: HashSet<FileId> = facts
            .iter()
            .filter(|f| f.language == "java")
            .map(|f| f.file)
            .collect();
        let mut bodies = read.bodies;
        bodies.extend(read.anonymous.iter().filter(|(f, _)| java.contains(f)));
        let mut anonymous = read.anonymous;
        anonymous.extend(&bodies);
        QualifiedHierarchy {
            langs: read.langs,
            def_keys: read.def_keys,
            method_bases: read.method_bases,
            anonymous,
            bodies,
            memo: RefCell::default(),
        }
    }

    /// The key of the class owning the definition at `(file, start)`.
    pub(crate) fn def_key(&self, file: FileId, start: u32) -> Option<&str> {
        self.def_keys.get(&(file, start)).map(String::as_str)
    }

    /// Whether the tree declares the class `key`.
    #[cfg(test)]
    pub(crate) fn declares(&self, language: &str, key: &str) -> bool {
        self.langs
            .get(language)
            .is_some_and(|t| t.declared.contains(key))
    }

    /// The ancestors of the class `key`, breadth first, bounded and
    /// cycle-safe.
    pub(crate) fn ancestors(&self, language: &str, key: &str) -> Rc<Vec<String>> {
        if let Some(v) = self.memo.borrow().get(language).and_then(|m| m.get(key)) {
            return v.clone();
        }
        let v = Rc::new(
            self.langs
                .get(language)
                .map(|t| walk(key, &t.bases))
                .unwrap_or_default(),
        );
        self.memo
            .borrow_mut()
            .entry(language.to_string())
            .or_default()
            .insert(key.to_string(), v.clone());
        v
    }

    /// The bases a method record names beyond its class's (a Java
    /// anonymous class body's), each followed by its own ancestors.
    pub(crate) fn method_ancestors(
        &self,
        language: &str,
        file: FileId,
        start: u32,
    ) -> Vec<String> {
        let Some(bases) = self.method_bases.get(&(file, start)) else {
            return Vec::new();
        };
        let mut out: Vec<String> = Vec::new();
        for b in bases {
            if !out.contains(b) {
                out.push(b.clone());
            }
            for a in self.ancestors(language, b).iter() {
                if !out.contains(a) {
                    out.push(a.clone());
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_base_named_twice_is_settled_when_one_mention_is() {
        let mut v: Vec<(String, bool)> =
            [("b", false), ("a", false), ("b", true), ("a", false)]
                .map(|(k, s)| (k.to_string(), s))
                .to_vec();
        super::merge_settled(&mut v);
        assert_eq!(v, [("b".to_string(), true), ("a".to_string(), false)]);
    }
}
