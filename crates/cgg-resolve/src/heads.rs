//! External module / package heads (FINDINGS A1).
//!
//! A call written through something the calling file imports from
//! *outside* the analyzed tree — `requests.post()` after `import
//! requests`, `uuid.NewString()` for a module outside every workspace
//! `go.mod`, `StringUtils.isBlank()` after `import
//! org.apache.commons.lang3.StringUtils`, `boost::split()` where no file
//! declares `boost` — is a call into that dependency. The workspace may
//! well have a callable of the same name (`app.util.post`, a local
//! `StringUtils`), and the name-matching steps of the cross-file resolver
//! (duck-typed fan-out, owner-type lookup, the bare-name fallbacks) would
//! bind the call to it. That edge is a coincidence of spelling, never a
//! call. Rust learnt this in 0.10.2 (`is_external_rust_head`,
//! `RefRecord::path_receiver`); this module is the same rule for the
//! other languages with import tables.
//!
//! "External" is decided structurally, from what the tree itself
//! declares, never from a list of package names:
//!
//! * **Python** — a module is the workspace's when its first segment is
//!   a directory or file stem of some analyzed Python file (or the head of
//!   a Python qualified name); a relative import always is.
//! * **JavaScript / TypeScript** — a relative specifier always is, and so
//!   is one no npm package can be named (`@/x`, `~/x`, `#x`: path
//!   aliases); a bare one when it names a `package.json` found in the
//!   tree, or when its first segment (after a `@` scope sigil) is a
//!   directory or file stem of an analyzed JS/TS file (tsconfig
//!   `paths`/`baseUrl` aliases resolve into the tree that way).
//! * **Go** — an import path is when it lies under a `module` path of a
//!   `go.mod` in the tree, or when some analyzed Go directory ends with
//!   the whole path (vendored or GOPATH-style). A file with no `go.mod`
//!   above it falls back to the package directory name.
//! * **Java / Kotlin** — a package is when the tree declares it, a
//!   sub-package of it, or a package beneath it.
//! * **C#** — a namespace is when the tree declares it (or one beneath
//!   it); a bare type name is looked up only in the namespaces the
//!   calling file can see (its own and enclosing namespaces, its `using`
//!   directives and its project's: `cgg_lang::cs_project`).
//! * **C++** — a `ns::` head is when some C/C++ qualified name has a scope
//!   segment of that name, after the file's namespace aliases.
//!
//! Every test errs toward "workspace": a wrongly-judged external head
//! would drop a real edge, a wrongly-judged workspace head only keeps the
//! behaviour cgg had before. Built sorted-insensitive (sets that are only
//! probed), so `--jobs` cannot change an answer.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};

use cgg_core::{FileFacts, RefRecord, graph::Graph, ids::FileId};

/// What the whole tree declares, per language family. Built once per run.
#[derive(Debug, Default)]
pub(crate) struct WorkspaceVocab {
    /// Python: every directory name and file stem of an analyzed Python
    /// file, and the first segment of every Python qualified name.
    py_names: HashSet<String>,
    /// JS/TS: package names (`package.json`, `deno.json`) and exact path
    /// aliases found above analyzed files.
    pub(crate) npm_packages: HashSet<String>,
    /// JS/TS: path-alias prefixes (tsconfig `"@app/*"` → `@app/`, a
    /// Deno import-map key `"@/"`), sorted.
    pub(crate) js_alias_prefixes: Vec<String>,
    /// JS/TS: every directory name and file stem of an analyzed file.
    js_names: HashSet<String>,
    /// JS/TS: the Cypress custom commands some file of the run registers
    /// with `add`/`addQuery` (`cypress-command` view refs): project code,
    /// which `--externals` never attributes to Cypress
    /// ([`Self::cypress_command`]). The resolver makes the call Cypress's
    /// all the same; `frameworks::cypress` links it to the registration.
    cypress_commands: HashSet<String>,
    /// Go: `go.mod` module paths (and locally replaced modules), sorted.
    go_modules: Vec<String>,
    /// Go: every `/`-joined suffix of every directory holding a Go file.
    go_dir_suffixes: HashSet<String>,
    /// Java/Kotlin: declared packages.
    jvm_packages: HashSet<String>,
    /// Java/Kotlin: every declared package and each of its ancestors.
    jvm_prefixes: HashSet<String>,
    /// Java/Kotlin: first segments of declared packages.
    jvm_roots: HashSet<String>,
    /// C#: declared namespaces and each of their ancestors.
    cs_prefixes: HashSet<String>,
    /// C#: first segments of declared namespaces.
    cs_roots: HashSet<String>,
    /// C#: namespaces each file declares.
    cs_file_namespaces: HashMap<FileId, Vec<String>>,
    /// C/C++: every scope segment (namespace or class) of a C-family
    /// qualified name, template arguments dropped, plus class names
    /// known only from their fields.
    cpp_scopes: HashSet<String>,
    /// Java/Kotlin/Scala: every segment of every declared package — what
    /// a Scala relative import (`import util.Helpers` inside `a.b`, for
    /// `a.b.util`) can start with.
    jvm_segments: HashSet<String>,
    /// Python: dotted module paths the tree's own files are importable
    /// under — every path suffix of two or more segments
    /// (`agents.documenter` for `src/agents/documenter.py`), and the
    /// single name of a top-level module or package (one whose directory
    /// is no package). Strict, unlike `py_names`: read by framework
    /// detection, where a wrongly in-tree import loses a framework.
    py_modules: HashSet<String>,
    /// C#: namespaces the tree declares (not their ancestors).
    cs_declared: HashSet<String>,
    /// Rust: crate names of the tree's own crates.
    rust_crates: HashSet<String>,
    /// Scala: the name of every class, trait and object a Scala callable
    /// is declared in, and every member value a Scala type declares
    /// (`val io = …`): a name a receiver can be headed by in some class.
    scala_owners: HashSet<String>,
    /// QL: every import module path (and suffix) a `.ql`/`.qll` file in
    /// the tree provides, `/`-joined and extensionless.
    ql_files: HashSet<String>,
    /// QL: every class, type alias, newtype (and branch), module, module
    /// parameter and predicate signature a `.ql`/`.qll` file declares
    /// (`FileFacts::type_names`), at any depth: a receiver or qualifier
    /// the tree can mean, whatever file declares it.
    ql_types: HashSet<String>,
    /// Lua: every path under a host global some file writes
    /// (`FileFacts::host_global_writes`), and every module path a Lua file
    /// of the tree is (`vim/lsp.lua` is `vim.lsp`): the parts of a host's
    /// table the tree supplies.
    lua_host_supplied: HashSet<String>,
    /// Dart, Swift: every type the tree declares or extends, by language.
    declared_types: HashMap<String, HashSet<String>>,
    /// Dart: every analyzed file's path in the tree. Swift: every
    /// directory name of one (a module is a directory).
    dart_files: Vec<String>,
    swift_dirs: HashSet<String>,
    /// C#: every type the tree declares.
    cs_types: HashSet<String>,
}

impl WorkspaceVocab {
    /// Lua: whether the tree supplies the part of a host global's table a
    /// call through `path` (`kong.db.users`, `_G.`-less, `:` read as `.`)
    /// is written through: the tree writes it or a table above it, of at
    /// least two segments (`kong.db`), or a module file is one of them.
    pub(crate) fn lua_host_supplies(&self, path: &str) -> bool {
        let segs: Vec<&str> = path.split('.').collect();
        (2..=segs.len()).any(|n| self.lua_host_supplied.contains(&segs[..n].join(".")))
    }

    pub(crate) fn build(graph: &Graph, facts: &[FileFacts]) -> Self {
        let mut v = WorkspaceVocab::default();
        let mut go_modules: HashSet<String> = HashSet::new();
        let mut js_alias: HashSet<String> = HashSet::new();
        // Paths inside the tree: a directory the tree merely sits in
        // (`~/django/proj/`) names no workspace module.
        let tree =
            |f: &FileFacts| std::path::PathBuf::from(f.path_in_tree().into_owned());
        let py_package_dirs: HashSet<String> = facts
            .iter()
            .filter(|f| f.language == "python")
            .filter(|f| f.path.file_name().is_some_and(|n| n == "__init__.py"))
            .filter_map(|f| tree(f).parent().map(|d| normal_components(d).join("/")))
            .collect();
        for f in facts {
            match f.language.as_str() {
                // A Jinja template read as Python (`templates/django/x.html`)
                // is no module: its path names no package.
                "python" if is_view_template(f) => {}
                "python" => {
                    path_names(&tree(f), &mut v.py_names);
                    py_module_keys(&tree(f), &py_package_dirs, &mut v.py_modules);
                }
                "lua" => {
                    v.lua_host_supplied
                        .extend(f.host_global_writes.iter().cloned());
                    let mut segs = normal_components(&tree(f).with_extension(""));
                    if segs.last().is_some_and(|l| l == "init") {
                        segs.pop();
                    }
                    // `…/vim/lsp/buf.lua` is `vim.lsp.buf` wherever the
                    // module root is: every suffix starting at a host
                    // global.
                    for (i, s) in segs.iter().enumerate() {
                        if i + 1 < segs.len()
                            && cgg_core::stdlib::LUA_HOST_GLOBALS.contains(&s.as_str())
                        {
                            v.lua_host_supplied.insert(segs[i..].join("."));
                        }
                    }
                }
                "rust" => {
                    for imp in f.imports.iter().filter(|i| i.kind == "crate-root") {
                        v.rust_crates.insert(imp.path.trim().to_string());
                    }
                }
                "javascript" | "typescript" => {
                    path_names(&tree(f), &mut v.js_names);
                    v.cypress_commands.extend(
                        f.view_refs
                            .iter()
                            .filter(|r| {
                                r.kind
                                    == cgg_lang::plugins::javascript::CYPRESS_COMMAND_KIND
                                    && cgg_lang::angularjs::field(&r.detail, "verb")
                                        .is_some_and(|v| {
                                            cgg_core::stdlib::CYPRESS_COMMAND_REGISTRARS
                                                .contains(&v)
                                        })
                            })
                            .map(|r| r.name.clone()),
                    );
                    for p in &f.packages {
                        match p.split_once('*') {
                            Some((prefix, _)) => js_alias.insert(prefix.to_string()),
                            None if p.ends_with('/') => js_alias.insert(p.clone()),
                            None => v.npm_packages.insert(p.clone()),
                        };
                    }
                }
                "go" => {
                    go_modules.extend(f.packages.iter().cloned());
                    if let Some(dir) = tree(f).parent() {
                        let segs: Vec<String> = normal_components(dir);
                        for i in 0..segs.len() {
                            v.go_dir_suffixes.insert(segs[i..].join("/"));
                        }
                    }
                }
                "scala" => {
                    v.scala_owners
                        .extend(f.class_fields.iter().map(|cf| cf.field_name.clone()));
                    for imp in f.imports.iter().filter(|i| i.kind == "scala-package") {
                        let p = imp.path.trim();
                        if p.is_empty() {
                            continue;
                        }
                        v.jvm_packages.insert(p.to_string());
                        insert_prefixes(p, &mut v.jvm_prefixes);
                        if let Some(root) = p.split('.').next() {
                            v.jvm_roots.insert(root.to_string());
                        }
                        v.jvm_segments.extend(p.split('.').map(str::to_string));
                    }
                }
                "dart" | "swift" => {
                    let types = v.declared_types.entry(f.language.clone()).or_default();
                    for r in &f.view_refs {
                        if r.kind == cgg_lang::plugins::CLASS_BASES_KIND {
                            types.extend(r.name.split(['.', ':']).map(str::to_string));
                        }
                    }
                    for d in &f.definitions {
                        types.extend(
                            d.qualified_name.split(['.', ':']).map(str::to_string),
                        );
                    }
                    types.extend(f.type_aliases.iter().map(|a| a.name.clone()));
                    let path = tree(f);
                    if f.language == "dart" {
                        v.dart_files.push(path.to_string_lossy().replace('\\', "/"));
                    } else if let Some(dir) = path.parent() {
                        v.swift_dirs.extend(normal_components(dir));
                    }
                }
                "java" | "kotlin" | "groovy" => {
                    for p in &f.packages {
                        v.jvm_segments.extend(p.split('.').map(str::to_string));
                        v.jvm_packages.insert(p.clone());
                        insert_prefixes(p, &mut v.jvm_prefixes);
                        if let Some(root) = p.split('.').next() {
                            v.jvm_roots.insert(root.to_string());
                        }
                    }
                }
                "csharp" => {
                    for c in &f.classes {
                        v.cs_types.insert(bare_type(&c.class_qn).to_string());
                    }
                    for d in &f.definitions {
                        v.cs_types
                            .extend(d.qualified_name.split('.').map(str::to_string));
                    }
                    v.cs_declared.extend(f.packages.iter().cloned());
                    for ns in &f.packages {
                        insert_prefixes(ns, &mut v.cs_prefixes);
                        if let Some(root) = ns.split('.').next() {
                            v.cs_roots.insert(root.to_string());
                        }
                    }
                    if !f.packages.is_empty() {
                        v.cs_file_namespaces.insert(f.file, f.packages.clone());
                    }
                }
                "ql" => {
                    let mut components: Vec<String> =
                        normal_components(&tree(f)).into_iter().collect();
                    if let Some(last) = components.last_mut() {
                        if let Some(stem) = last.strip_suffix(".qll") {
                            *last = stem.to_string();
                        } else if let Some(stem) = last.strip_suffix(".ql") {
                            *last = stem.to_string();
                        }
                    }
                    for i in 0..components.len() {
                        v.ql_files.insert(components[i..].join("/"));
                    }
                    v.ql_types.extend(f.type_names.iter().cloned());
                }
                "cpp" | "c" | "objc" => {
                    for ft in &f.field_types {
                        v.cpp_scopes.insert(bare_scope(&ft.owner).to_string());
                    }
                    // `using json = nlohmann::json;` / `typedef … Foo;`: a
                    // type the tree names, whatever it aliases.
                    for a in &f.type_aliases {
                        v.cpp_scopes.insert(bare_scope(&a.name).to_string());
                    }
                }
                _ => {}
            }
        }
        for c in graph.callables.values() {
            match c.language.as_str() {
                "scala" => {
                    let segs: Vec<&str> = c.qualified_name.split("::").collect();
                    for s in &segs[..segs.len().saturating_sub(1)] {
                        v.scala_owners.insert((*s).to_string());
                    }
                }
                "python" => {
                    if let Some(head) = c.qualified_name.split('.').next() {
                        v.py_names.insert(head.to_string());
                    }
                }
                "cpp" | "c" | "objc" => {
                    // Only a qualified name that is a scope path ending in
                    // the callable's own name says what its scopes are; a
                    // mis-split declaration (`std::string to_string`) does
                    // not declare a namespace `std`.
                    let qn = c.qualified_name.as_str();
                    if qn != c.simple_name
                        && !qn
                            .strip_suffix(c.simple_name.as_str())
                            .is_some_and(|p| p.ends_with("::"))
                    {
                        continue;
                    }
                    let segs: Vec<&str> = qn.split("::").collect();
                    for s in &segs[..segs.len().saturating_sub(1)] {
                        let s = bare_scope(s);
                        if !s.is_empty() {
                            v.cpp_scopes.insert(s.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        v.go_modules = go_modules.into_iter().collect();
        v.go_modules.sort();
        v.js_alias_prefixes = js_alias.into_iter().filter(|p| !p.is_empty()).collect();
        v.js_alias_prefixes.sort();
        v
    }

    /// Whether an import names one of the tree's own modules, judged
    /// strictly: framework detection asks this, so a package of the tree
    /// named like a framework (`agents/`) is not taken for it, while a
    /// module merely sharing a name with one (`proj/celery.py`, importable
    /// only as `proj.celery`) does not hide the real one. `false` for a
    /// language it cannot judge.
    pub(crate) fn declares_import(&self, language: &str, path: &str) -> bool {
        let p = path.trim().trim_matches(|c| c == '"' || c == '\'');
        if p.is_empty() {
            return false;
        }
        let under = |p: &str, declared: &str, sep: char| {
            p == declared || p.strip_prefix(declared).is_some_and(|r| r.starts_with(sep))
        };
        match language {
            "python" => {
                !p.starts_with('.')
                    && self
                        .py_modules
                        .contains(p.split(" as ").next().unwrap_or(p).trim())
            }
            "javascript" | "typescript" => {
                let pkg = npm_package_of(p);
                self.npm_packages.contains(pkg)
                    || self.npm_packages.contains(p)
                    || p.starts_with("@/")
                    || p.starts_with(['~', '#', '$'])
                    || self
                        .js_alias_prefixes
                        .iter()
                        .any(|a| p.starts_with(a.as_str()))
            }
            "go" => self.go_modules.iter().any(|m| under(p, m, '/')),
            "java" | "kotlin" | "scala" => {
                let p = p.trim_end_matches(".*").trim_end_matches("._");
                self.jvm_packages.iter().any(|d| under(p, d, '.'))
            }
            "csharp" => {
                let p = p.trim_start_matches("global::");
                self.cs_declared.iter().any(|d| under(p, d, '.'))
            }
            "rust" => {
                let head = p.split("::").next().unwrap_or(p).trim();
                self.rust_crates.contains(head)
            }
            _ => false,
        }
    }

    pub(crate) fn py_workspace(&self, module: &str) -> bool {
        if module.starts_with('.') {
            return true;
        }
        let head = module.split('.').next().unwrap_or(module).trim();
        head.is_empty() || self.py_names.contains(head)
    }

    /// Whether a call named `name` through the receiver head `head` is a
    /// Cypress custom command the run registers (`cy.login()`,
    /// `cy.get(s).login()` after `Cypress.Commands.add("login", …)`).
    pub(crate) fn cypress_command(&self, head: &str, name: &str) -> bool {
        head == cgg_core::stdlib::CYPRESS_COMMAND_RECEIVER
            && self.cypress_commands.contains(name)
    }

    pub(crate) fn js_workspace(&self, spec: &str) -> bool {
        let spec = spec.trim();
        if spec.is_empty() || spec.starts_with('.') || spec.starts_with('/') {
            return true;
        }
        // No npm package can be named `@/x` (a scope is never empty), `~x`,
        // `#x` or `$x`: those are path aliases (tsconfig `paths`, bundler
        // `~`, package.json `imports`, SvelteKit `$lib`), and they resolve
        // into the tree.
        if spec.starts_with("@/") || spec.starts_with(['~', '#', '$']) {
            return true;
        }
        let pkg = npm_package_of(spec);
        if self.npm_packages.contains(pkg)
            || self.npm_packages.contains(spec)
            || self
                .js_alias_prefixes
                .iter()
                .any(|p| spec.starts_with(p.as_str()))
        {
            return true;
        }
        let stripped = spec
            .trim_start_matches(['@', '~', '#'])
            .trim_start_matches('/');
        let head = stripped.split('/').next().unwrap_or("");
        // `require('yapi.js')` through NODE_PATH names the file `yapi.js`.
        let head = [".js", ".mjs", ".cjs", ".jsx", ".ts", ".tsx"]
            .iter()
            .find_map(|ext| head.strip_suffix(ext))
            .unwrap_or(head);
        !head.is_empty() && !head.contains(':') && self.js_names.contains(head)
    }

    /// Whether a Go import path is a package of a module some `go.mod`
    /// of the tree declares (`my-app/internal/x` under `module
    /// my-app`), whatever its first element looks like.
    pub(crate) fn go_in_module(&self, path: &str) -> bool {
        let path = path.trim();
        self.go_modules.iter().any(|m| {
            path == m
                || path
                    .strip_prefix(m.as_str())
                    .is_some_and(|r| r.starts_with('/'))
        })
    }

    pub(crate) fn go_workspace(&self, path: &str, file_has_module: bool) -> bool {
        let path = path.trim();
        if path.is_empty() {
            return true;
        }
        if self.go_in_module(path) {
            return true;
        }
        if self.go_dir_suffixes.contains(path) {
            return true;
        }
        // No `go.mod` above the calling file: there is no module graph
        // to judge by, so only a package directory of the same name
        // keeps the import in the workspace — the conservative reading.
        !file_has_module
            && self
                .go_dir_suffixes
                .contains(path.rsplit('/').next().unwrap_or(path))
    }

    /// A QL import module (`a/b/C`) is the tree's when a file in the tree
    /// provides that path or a path suffix.
    pub(crate) fn ql_workspace(&self, module: &str) -> bool {
        let m = module.trim().trim_matches('/');
        // Every component suffix of each file's path is in the set, so a
        // module path a file ends with is found by one lookup.
        !m.is_empty() && self.ql_files.contains(m)
    }

    /// A package (`a.b.c`) is the tree's when the tree declares it, one of
    /// its sub-packages, or a package it sits beneath.
    fn jvm_workspace(&self, pkg: &str) -> bool {
        if pkg.is_empty() || self.jvm_prefixes.contains(pkg) {
            return true;
        }
        let mut cut = pkg;
        while let Some((head, _)) = cut.rsplit_once('.') {
            if self.jvm_packages.contains(head) {
                return true;
            }
            cut = head;
        }
        false
    }

    /// Dart: whether a `package:` URI can name a file of the tree
    /// (`package:app/src/a.dart` for `lib/src/a.dart`).
    fn dart_workspace(&self, uri: &str) -> bool {
        let Some((_, file)) = uri
            .strip_prefix("package:")
            .and_then(|rest| rest.split_once('/'))
        else {
            return !uri.starts_with("dart:");
        };
        self.dart_files.iter().any(|p| {
            p.strip_suffix(file)
                .is_some_and(|dir| dir.is_empty() || dir.ends_with('/'))
        })
    }

    /// A C# namespace or type path (`A.B` / `A.B.Type`) is the tree's when
    /// some prefix of it is a declared namespace, or it is the ancestor of
    /// one.
    fn cs_workspace(&self, path: &str) -> bool {
        if path.is_empty() || self.cs_prefixes.contains(path) {
            return true;
        }
        let mut cut = path;
        while let Some((head, _)) = cut.rsplit_once('.') {
            if self.cs_prefixes.contains(head) {
                return true;
            }
            cut = head;
        }
        false
    }
}

/// A qualified type name's last segment.
fn bare_type(qn: &str) -> &str {
    qn.rsplit(['.', ':', '\\']).next().unwrap_or(qn)
}

/// The field types of each file that come from outside the tree, and the
/// in-tree extension methods a value of one can still take.
#[derive(Debug, Default)]
pub struct OutsideTypes {
    /// File → the types its fields are declared with, as recorded
    /// (`Tmpl`, `ak.Producer`).
    by_file: HashMap<FileId, HashSet<String>>,
    /// `(language, method)` declared by a Dart `extension` or in a Scala
    /// implicit class or `extension` clause: reached through any receiver.
    extensions: HashSet<(String, String)>,
}

impl OutsideTypes {
    /// Whether a call of `method` on a field declared `ty` in `file` can
    /// only enter code outside the tree.
    pub fn leaves(&self, file: FileId, language: &str, ty: &str, method: &str) -> bool {
        self.by_file.get(&file).is_some_and(|t| t.contains(ty))
            && !self
                .extensions
                .contains(&(language.to_string(), method.to_string()))
    }
}

/// The [`OutsideTypes`] of a run.
pub fn outside_types(graph: &Graph, facts: &[FileFacts]) -> OutsideTypes {
    use rayon::prelude::*;
    let vocab = WorkspaceVocab::build(graph, facts);
    let by_file = facts
        .par_iter()
        .filter_map(|f| {
            let prefix = crate::type_hints::inherited_field_prefix(&f.language)
                .filter(|p| !p.is_empty())?;
            let candidates: std::collections::BTreeSet<String> = f
                .local_types
                .iter()
                .filter(|lt| lt.var_name.starts_with(prefix))
                // Python and JS/TS read every other recorded field type
                // whatever it names.
                .filter(|lt| {
                    !matches!(f.language.as_str(), "python" | "javascript" | "typescript")
                        || lt.var_name.ends_with(cgg_core::FIELD_VALUE_SUFFIX)
                })
                .filter(|lt| !lt.type_name.is_empty())
                .map(|lt| lt.type_name.clone())
                .collect();
            if candidates.is_empty() {
                return None;
            }
            let heads = FileHeads::build(f, &vocab);
            let outside: HashSet<String> = candidates
                .into_iter()
                .filter(|ty| heads.outside_type(&f.language, ty, &vocab))
                .collect();
            (!outside.is_empty()).then_some((f.file, outside))
        })
        .collect();
    let mut extensions = HashSet::new();
    for f in facts {
        match f.language.as_str() {
            "dart" => extensions.extend(
                f.definitions
                    .iter()
                    .filter(|d| d.qualified_name == d.simple_name)
                    .map(|d| (f.language.clone(), d.simple_name.clone())),
            ),
            "scala" => {
                let implicit: HashSet<&str> = f
                    .definitions
                    .iter()
                    .filter(|d| {
                        d.signature_hint.contains("implicit ")
                            && d.signature_hint.contains("class ")
                    })
                    .map(|d| d.simple_name.as_str())
                    .collect();
                extensions.extend(
                    f.definitions
                        .iter()
                        .filter(|d| {
                            crate::names::owner_from_qn(&d.qualified_name)
                                .is_some_and(|o| implicit.contains(bare_type(o)))
                        })
                        .map(|d| (f.language.clone(), d.simple_name.clone())),
                );
                extensions.extend(
                    f.view_refs
                        .iter()
                        .filter(|v| {
                            v.kind == cgg_lang::plugins::scala::EXTENSION_METHOD_KIND
                        })
                        .map(|v| (f.language.clone(), v.name.clone())),
                );
            }
            _ => {}
        }
    }
    OutsideTypes {
        by_file,
        extensions,
    }
}

/// [`FileHeads::py_external_params`] for `facts`, given its import
/// bindings.
fn py_external_params(
    facts: &FileFacts,
    bound: &HashMap<String, Binding>,
) -> Vec<PyExternalParam> {
    // The web frameworks this file imports whose handlers are passed a
    // request, by the parameter's name.
    let requests: Vec<_> = cgg_core::stdlib::PY_REQUEST_PARAMS
        .iter()
        .filter(|(framework, _, _)| {
            bound
                .values()
                .any(|b| b.external && b.module.split('.').next() == Some(framework))
        })
        .collect();
    let mut out = Vec::new();
    for d in &facts.definitions {
        if !requests.is_empty()
            && let Some(first) = py_first_param(&d.signature_hint)
        {
            out.extend(requests.iter().filter(|(_, p, _)| *p == first).map(
                |(framework, p, members)| PyExternalParam {
                    span: (d.start_byte, d.end_byte),
                    name: p.to_string(),
                    module: framework.to_string(),
                    members: Some(members),
                },
            ));
        }
        if !d.signature_hint.contains(':') {
            continue;
        }
        for (_, name, ty) in crate::type_hints::collect_param_types(d, "python") {
            let Some(b) = bound.get(leading_ident(&ty)).filter(|b| {
                b.external && !cgg_core::stdlib::is_py_open_type_module(&b.module)
            }) else {
                continue;
            };
            out.push(PyExternalParam {
                span: (d.start_byte, d.end_byte),
                name,
                module: b.module.clone(),
                members: None,
            });
        }
    }
    out
}

/// A Python parameter that holds a dependency's object.
#[derive(Debug, Clone)]
struct PyExternalParam {
    /// The byte span of the function declaring it.
    span: (u32, u32),
    name: String,
    module: String,
    /// The members known to be the dependency's own; `None`: all of them
    /// (the parameter is annotated with the type).
    members: Option<&'static [&'static str]>,
}

/// The first parameter of a Python signature after `self`/`cls`, when it
/// has neither an annotation nor a default.
fn py_first_param(signature: &str) -> Option<&str> {
    let (_, params) = signature.split_once('(')?;
    params
        .split([',', ')'])
        .map(str::trim)
        .find(|p| !matches!(*p, "self" | "cls"))
        .filter(|p| is_ident(p))
}

/// One name the calling file binds through an import.
#[derive(Debug, Clone)]
struct Binding {
    module: String,
    external: bool,
    /// The name is the module itself (`import requests`, `import * as
    /// fs`, a default import, a Go package), not a symbol taken out of
    /// one. Only then is a call chained off it (`requests.get(u).json()`)
    /// a call into the dependency too: a symbol can be an identity-like
    /// function (`verify(mock).run()`) whose result is a workspace value.
    module_binding: bool,
}

/// The calling file's import bindings, judged against [`WorkspaceVocab`].
#[derive(Debug, Default)]
pub(crate) struct FileHeads {
    /// Locally bound name (module alias, imported symbol, imported type)
    /// → where it comes from. A name two imports bind keeps the
    /// workspace reading if either is the workspace's.
    bound: HashMap<String, Binding>,
    /// Java/Kotlin: first segments of this file's own package and import
    /// paths — what a package-qualified receiver can start with.
    jvm_roots: HashSet<String>,
    /// C#: first segments of this file's `using` namespaces.
    cs_using_roots: HashSet<String>,
    /// C#: namespaces a bare type name is looked up in from this file.
    cs_visible: HashSet<String>,
    /// C++: namespace aliases, alias → target.
    cpp_aliases: HashMap<String, String>,
    /// Simple names this file defines. A bare call to one of them may be
    /// the local definition shadowing an import of the same name (a
    /// minified bundle reuses every short name), so it is never refused.
    own_defs: HashSet<String>,
    /// Parameters and locals: a receiver headed by one is that value,
    /// not an import of the same name.
    pub(crate) locals: crate::scope::FileLocals,
    /// The simple names of the classes this file declares (from
    /// `FileFacts::classes`).
    pub(crate) own_classes: HashSet<String>,
    /// Solidity `using L for T;` directives as `(L, T)`, `T` being `*`
    /// for `using L for *;`. In declaration order.
    pub(crate) using_for: Vec<(String, String)>,
    /// JS/TS: the test-harness globals the file reaches unbound
    /// ([`cgg_core::FileFacts::harness_globals`]).
    harness_globals: HashSet<String>,
    /// Dart, Swift: the one module the file imports, when it is outside
    /// the tree. These imports name no type, so a type the tree does not
    /// declare is known to be that module's only when there is no other.
    sole_module: Option<String>,
    /// Python parameters annotated with a type the file imports from a
    /// dependency (`request: Request`, `s: requests.Session`), as (the
    /// function's span, the parameter, the dependency).
    py_external_params: Vec<PyExternalParam>,
    /// The spans of the file's Python definitions, when any parameter is
    /// in [`Self::py_external_params`]: which function a parameter
    /// binding belongs to.
    py_def_spans: Vec<(u32, u32)>,
}

impl FileHeads {
    pub(crate) fn build(facts: &FileFacts, vocab: &WorkspaceVocab) -> Self {
        Self::build_with(facts, &facts.imports, vocab)
    }

    /// [`Self::build`] over `imports` in place of the file's own: a view
    /// of the file that sees only some of its imports (those visible at a
    /// set of call sites, [`cgg_core::ImportRecord::scope`]).
    pub(crate) fn build_with(
        facts: &FileFacts,
        imports: &[cgg_core::ImportRecord],
        vocab: &WorkspaceVocab,
    ) -> Self {
        let mut h = FileHeads {
            own_defs: facts
                .definitions
                .iter()
                .map(|d| d.simple_name.clone())
                .collect(),
            locals: crate::scope::FileLocals::build(facts),
            own_classes: facts
                .classes
                .iter()
                .filter_map(|c| c.class_qn.rsplit(['.', ':', '\\']).next())
                .filter(|n| !n.is_empty())
                .map(str::to_string)
                .collect(),
            harness_globals: facts.harness_globals.iter().cloned().collect(),
            ..FileHeads::default()
        };
        let lang = facts.language.as_str();
        let mut bind =
            |name: &str, module: &str, external: bool, module_binding: bool| {
                let name = name.trim();
                if name.is_empty() || name == "*" || name == "_" {
                    return;
                }
                h.bound
                    .entry(name.to_string())
                    .and_modify(|b| {
                        if !external {
                            b.external = false;
                            b.module = module.to_string();
                        }
                        b.module_binding &= module_binding;
                    })
                    .or_insert_with(|| Binding {
                        module: module.to_string(),
                        external,
                        module_binding,
                    });
            };
        match lang {
            "python" => {
                for imp in imports {
                    match imp.kind.as_str() {
                        "import" => {
                            // `import a.b`, `import a.b as c`, `import a, b as c`
                            // (the plugin keeps a comma list in `path`, and
                            // the last item's alias in `alias`).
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
                                        (item, item.split('.').next().unwrap_or(item))
                                    }
                                };
                                if module.is_empty() {
                                    continue;
                                }
                                bind(local, module, !vocab.py_workspace(module), true);
                            }
                        }
                        "from-import" => {
                            let module = imp.path.trim();
                            if module.is_empty() {
                                continue;
                            }
                            let external = !vocab.py_workspace(module);
                            for item in imp.alias.split(',') {
                                let item =
                                    item.trim().trim_matches(|c| c == '(' || c == ')');
                                let local = match item.split_once(" as ") {
                                    Some((_, a)) => a.trim(),
                                    None => item.trim(),
                                };
                                bind(local, module, external, false);
                            }
                        }
                        _ => {}
                    }
                }
            }
            "javascript" | "typescript" => {
                for imp in imports {
                    let spec = imp.path.trim();
                    match imp.kind.as_str() {
                        "import" if !imp.alias.trim().is_empty() => {
                            bind(&imp.alias, spec, !vocab.js_workspace(spec), true);
                        }
                        "from-import" => {
                            let external = !vocab.js_workspace(spec);
                            for item in imp.alias.split(',') {
                                let item = item.trim();
                                // `import axios from 'axios'` arrives as
                                // `default as axios`: the module's own value.
                                let (local, module_binding) =
                                    match item.split_once(" as ") {
                                        Some((orig, a)) => {
                                            (a.trim(), orig.trim() == "default")
                                        }
                                        None => (item, false),
                                    };
                                bind(local, spec, external, module_binding);
                            }
                        }
                        _ => {}
                    }
                }
            }
            "go" => {
                let has_module = !facts.packages.is_empty();
                for imp in imports.iter().filter(|i| i.kind == "import") {
                    let path = imp.path.trim();
                    let external = !vocab.go_workspace(path, has_module);
                    let alias = imp.alias.trim();
                    if !alias.is_empty() {
                        // `_` (side effect) and `.` (dot import) bind no
                        // qualifier.
                        if alias != "_" && alias != "." {
                            bind(alias, path, external, true);
                        }
                        continue;
                    }
                    let raw_last = path.rsplit('/').next().unwrap_or(path);
                    bind(raw_last, path, external, true);
                    let pkg = go_package_name(path);
                    if pkg != raw_last {
                        bind(&pkg, path, external, true);
                    }
                }
            }
            "java" | "kotlin" | "groovy" => {
                for p in &facts.packages {
                    if let Some(root) = p.split('.').next() {
                        h.jvm_roots.insert(root.to_string());
                    }
                }
                // A property of another file carries its type's path here
                // (`kotlin_scope::settle_kotlin_names`).
                if lang == "kotlin" {
                    h.jvm_roots.extend(
                        facts
                            .module_types
                            .iter()
                            .filter_map(|m| m.type_name.split_once('.'))
                            .map(|(root, _)| root.to_string()),
                    );
                }
                for imp in imports {
                    let path = imp.path.trim();
                    if let Some(root) = path.split('.').next() {
                        h.jvm_roots.insert(root.to_string());
                    }
                    let last = path.rsplit('.').next().unwrap_or(path);
                    let typed = last.starts_with(char::is_uppercase);
                    let local = if imp.alias.trim().is_empty() {
                        last
                    } else {
                        imp.alias.trim()
                    };
                    let pkg = jvm_package_of(path);
                    match (lang, imp.kind.as_str()) {
                        // Java `import a.b.C;` binds a type; `import a.b.*;`
                        // reaches the plugin as `a.b` and binds nothing.
                        ("java" | "groovy", "import") if typed => {
                            bind(local, pkg, !vocab.jvm_workspace(pkg), false);
                        }
                        // `import static a.b.C.m;` binds `m`.
                        ("java" | "groovy", "from-import") => {
                            bind(local, pkg, !vocab.jvm_workspace(pkg), false);
                        }
                        // Kotlin imports types and top-level functions alike.
                        ("kotlin", "import") => {
                            bind(local, pkg, !vocab.jvm_workspace(pkg), false);
                        }
                        _ => {}
                    }
                }
            }
            "csharp" => {
                let own = vocab
                    .cs_file_namespaces
                    .get(&facts.file)
                    .cloned()
                    .unwrap_or_default();
                for ns in &own {
                    insert_prefixes(ns, &mut h.cs_visible);
                }
                for imp in imports {
                    if imp.kind != "using" {
                        continue;
                    }
                    let path = imp.path.trim();
                    // Only what the file writes: a type spelled in full
                    // (`Serilog.ILogger`) may still take an in-tree
                    // extension method.
                    if !imp.is_ambient()
                        && let Some(root) = path.split('.').next()
                    {
                        h.cs_using_roots.insert(root.to_string());
                    }
                    if imp.alias.trim().is_empty() {
                        // A `using` inside a namespace is resolved against
                        // every enclosing namespace too: `using Pipeline;`
                        // in `MediatR.Tests` can mean `MediatR.Pipeline`.
                        // One of the project's stands outside every
                        // namespace.
                        h.cs_visible.insert(path.to_string());
                        let own = if imp.is_ambient() {
                            &[]
                        } else {
                            own.as_slice()
                        };
                        for ns in own {
                            let mut cut = ns.as_str();
                            loop {
                                h.cs_visible.insert(format!("{cut}.{path}"));
                                match cut.rsplit_once('.') {
                                    Some((head, _)) => cut = head,
                                    None => break,
                                }
                            }
                        }
                    } else {
                        bind(&imp.alias, path, !vocab.cs_workspace(path), false);
                    }
                }
            }
            "dart" => {
                let mut open: Vec<&str> = Vec::new();
                for imp in imports {
                    let uri = imp.path.trim();
                    match imp.kind.as_str() {
                        "show" => {
                            for name in imp.alias.split(',') {
                                bind(name, uri, !vocab.dart_workspace(uri), false);
                            }
                        }
                        "import" => open.push(uri),
                        _ => {}
                    }
                }
                h.sole_module = match open.as_slice() {
                    [one] if !vocab.dart_workspace(one) => Some(one.to_string()),
                    _ => None,
                };
            }
            "swift" => {
                let mut open = imports.iter().filter(|i| i.kind == "import");
                h.sole_module = match (open.next(), open.next()) {
                    (Some(one), None) => {
                        let module = one.path.trim().split('.').next().unwrap_or("");
                        (!module.is_empty() && !vocab.swift_dirs.contains(module))
                            .then(|| module.to_string())
                    }
                    _ => None,
                };
            }
            "scala" => {
                for imp in imports {
                    let path = imp.path.trim();
                    // Only the file's own package names a package root: a
                    // Scala import can start at a value (`import
                    // spark.implicits._`), which is no package.
                    if imp.kind == "scala-package"
                        && let Some(root) = path.split('.').next()
                    {
                        h.jvm_roots.insert(root.to_string());
                    }
                    if imp.kind != "import" {
                        continue;
                    }
                    for (local, full) in scala_import_bindings(path) {
                        // A relative import (`import util.X` inside `a.b`)
                        // whose head names some declared package segment
                        // may be the tree's: kept.
                        let head = full.split('.').next().unwrap_or("");
                        let pkg = jvm_package_of(&full);
                        let module_binding = !full
                            .rsplit('.')
                            .next()
                            .is_some_and(|l| l.starts_with(char::is_uppercase));
                        let external = !vocab.jvm_workspace(pkg)
                            && !vocab.jvm_segments.contains(head)
                            && !vocab.scala_owners.contains(head);
                        let module = if module_binding { full.as_str() } else { pkg };
                        bind(&local, module, external, module_binding);
                    }
                }
            }
            "solidity" => {
                for imp in imports.iter().filter(|i| i.kind == "using-for") {
                    h.using_for.push((
                        imp.path.trim().to_string(),
                        imp.alias.trim().to_string(),
                    ));
                }
            }
            "ql" => {
                for imp in imports
                    .iter()
                    .filter(|i| matches!(i.kind.as_str(), "include" | "module-alias"))
                {
                    let raw = imp.path.trim();
                    let (file, inner) = match raw.split_once("::") {
                        Some((f, i)) => (f, Some(i)),
                        None => (raw, None),
                    };
                    let file = file.trim_end_matches(".qll");
                    let module = match inner {
                        Some(i) => format!("{}.{}", file.replace('/', "."), i),
                        None => file.replace('/', "."),
                    };
                    let last = file.rsplit('/').next().unwrap_or(file);
                    let local = if !imp.alias.trim().is_empty() {
                        imp.alias.trim()
                    } else {
                        inner
                            .and_then(|i| {
                                i.rsplit("::").next().unwrap_or(i).split('.').next()
                            })
                            .unwrap_or(last)
                    };
                    // A module alias names an in-tree module by definition.
                    let external = imp.kind == "include" && !vocab.ql_workspace(file);
                    bind(local, &module, external, true);
                }
            }
            "cpp" => {
                for imp in imports.iter().filter(|i| i.kind == "namespace-alias") {
                    h.cpp_aliases.insert(
                        imp.alias.trim().to_string(),
                        imp.path.trim().to_string(),
                    );
                }
            }
            _ => {}
        }
        if lang == "python" {
            h.py_external_params = py_external_params(facts, &h.bound);
            if !h.py_external_params.is_empty() {
                h.py_def_spans = facts
                    .definitions
                    .iter()
                    .map(|d| (d.start_byte, d.end_byte))
                    .collect();
            }
        }
        h
    }

    /// `--externals`: what an import binds `name` to, as
    /// `(module, external, module_binding)`.
    pub(crate) fn binding(&self, name: &str) -> Option<(&str, bool, bool)> {
        self.bound
            .get(name)
            .map(|b| (b.module.as_str(), b.external, b.module_binding))
    }

    /// Solidity: the libraries whose functions a value of type `ty` can
    /// call as members here — `using L for ty;` and `using L for *;`.
    pub(crate) fn libraries_for(&self, ty: &str) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for (lib, target) in &self.using_for {
            let target = target.split(['[', ' ']).next().unwrap_or(target);
            if (target == "*" || target == ty) && !out.contains(&lib.as_str()) {
                out.push(lib);
            }
        }
        out
    }

    /// The external module a call is written through, when it is one —
    /// `Some(module)` means the call must not be name-matched onto a
    /// workspace callable. `None` means "not provably external".
    /// Python: a call on a member of a parameter annotated with a
    /// dependency's type (`request.args.get(…)`, `request: Request` from
    /// Flask) is the dependency's too. The annotated parameter alone is
    /// retyped by the propagator (`request.get` reads as `Request.get`);
    /// its member is not, and the call's name matched any in-tree method.
    /// One member only: a deeper chain may pass through an attribute bag
    /// the program fills with its own objects (`app.state.manager.run()`,
    /// `request.state.auth.check()`). Not through a typing or bag type
    /// (`stdlib::PY_OPEN_TYPE_MODULES`), and only where that parameter is
    /// the binding in scope at the site (a nested function's own
    /// parameter of the name is another value). An unannotated `request`
    /// is the framework's in a file importing one that passes handlers a
    /// request (`stdlib::PY_REQUEST_PARAMS`), for that object's own
    /// members only.
    fn py_external_param_chain(&self, lang: &str, r: &RefRecord) -> Option<String> {
        if lang != "python" || self.py_external_params.is_empty() || r.retyped_receiver {
            return None;
        }
        let rh = r.receiver_hint.trim();
        let head = leading_ident(rh);
        let member = rh.get(head.len()..).and_then(|m| m.strip_prefix('.'));
        let member = member.filter(|m| !head.is_empty() && is_ident(m))?;
        let binding = self.locals.binding_decl_at(head, r.site_byte)?;
        if !binding.param {
            return None;
        }
        let owner = self
            .py_def_spans
            .iter()
            .filter(|(s, e)| *s <= binding.start && binding.start < *e)
            .min_by_key(|(s, e)| e - s)?;
        self.py_external_params
            .iter()
            .find(|p| {
                p.name == head
                    && p.span == *owner
                    && p.members.is_none_or(|m| m.contains(&member))
            })
            .map(|p| p.module.clone())
    }

    pub(crate) fn external_head(
        &self,
        lang: &str,
        r: &RefRecord,
        vocab: &WorkspaceVocab,
    ) -> Option<String> {
        if !matches!(
            lang,
            "python"
                | "javascript"
                | "typescript"
                | "go"
                | "java"
                | "kotlin"
                | "groovy"
                | "scala"
                | "csharp"
                | "cpp"
                | "ql"
                | "dart"
                | "swift"
        ) {
            return None;
        }
        let rh = r.receiver_hint.trim();
        if rh == cgg_core::VALUE_REF_HINT || rh == cgg_core::STRING_REF_HINT {
            return None;
        }
        if !rh.is_empty() && self.locals.shadows_receiver_head(r) {
            return self.py_external_param_chain(lang, r);
        }
        if rh.is_empty() {
            if r.dot_call || lang == "cpp" || self.own_defs.contains(r.name.as_str()) {
                return None;
            }
            // A bare call to a name the file imports from a dependency
            // (`from requests import post; post()`).
            return self
                .bound
                .get(r.name.as_str())
                .filter(|b| b.external)
                .map(|b| b.module.clone());
        }
        let path_shaped = is_path_shaped(rh);
        if lang == "cpp" {
            // `rapidjson::Value(x).Move()` / `std::make_shared<T>(…)->run()`:
            // the object is built by the call, and may be a workspace one.
            if !(r.path_receiver || rh.contains("::")) || !path_shaped {
                return None;
            }
            let raw_head = rh.split("::").next().unwrap_or("").trim();
            // Read the path through a namespace alias (`fs::` →
            // `std::filesystem::`).
            let path = match self.cpp_aliases.get(raw_head) {
                Some(target) => format!("{target}{}", &rh[raw_head.len()..]),
                None => rh.to_string(),
            };
            let segs: Vec<&str> = path.split("::").map(bare_scope).collect();
            let head = segs.first().copied().unwrap_or("");
            // `::f()` (global scope) and anything not a plain name.
            if head.is_empty() || !is_ident(head) {
                return None;
            }
            // Any scope on the path the tree declares keeps the call: a
            // namespace opened through a macro (`namespace KWSYS_NAMESPACE`,
            // spelled `cmsys::` by its callers) never reaches a qualified
            // name, but its classes (`cmsys::SystemTools`) do.
            if segs.iter().any(|s| vocab.cpp_scopes.contains(*s)) {
                return None;
            }
            return Some(head.to_string());
        }
        if lang == "ql" {
            // `X.super.m()` names the base, not a module; the super step
            // owns it.
            if super_like(rh) {
                return None;
            }
            let head = leading_ident(rh);
            if let Some(b) = self.bound.get(head) {
                return (b.external && (path_shaped || b.module_binding))
                    .then(|| b.module.clone());
            }
            // Only a module or a type can be external: a lowercase head
            // is a variable (`this`, `result`, `x`) or a primitive
            // (`string`), whose type propagation could not name, unless
            // the head qualifies a path (`m::p()`).
            if head.is_empty()
                || !path_shaped
                || (head.starts_with(|c: char| c.is_lowercase()) && !rh.contains("::"))
            {
                return None;
            }
            // A type or module some file declares — a class, alias,
            // newtype, module or module parameter, at any depth — is the
            // tree's whatever file it sits in; a file stem names the
            // file's own module.
            let module = rh.split("::").next().unwrap_or(rh).trim();
            if vocab.ql_types.contains(head)
                || vocab.ql_workspace(&module.replace('.', "/"))
            {
                return None;
            }
            return Some(module.to_string());
        }
        let head = leading_ident(rh);
        if head.is_empty() || matches!(head, "self" | "this" | "cls" | "super" | "Self") {
            return None;
        }
        if let Some(b) = self.bound.get(head) {
            return (b.external && (path_shaped || b.module_binding))
                .then(|| b.module.clone());
        }
        // A test harness's global object (`cy.intercept(…)`, `vi.fn()`),
        // which nothing in the file binds: the library's, chained calls
        // included (`cy.get(s).click()`). A local or parameter of the name
        // was ruled out above; a file defining it never records it. A
        // Cypress custom command the run registers (`cy.login()`) is
        // Cypress's call too: it reaches the registered function through
        // `frameworks::cypress`, never a same-named method by name.
        if matches!(lang, "javascript" | "typescript")
            && self.harness_globals.contains(head)
            && !self.own_defs.contains(head)
            && !self.own_classes.contains(head)
            && let Some(lib) = cgg_core::stdlib::js_harness_global(head)
        {
            return Some(lib.to_string());
        }
        if !path_shaped {
            return None;
        }
        match lang {
            "java" | "kotlin" | "groovy" => self.jvm_package_head(lang, rh, head, vocab),
            "scala" => self.scala_package_head(rh, head, vocab),
            "csharp" => self.cs_namespace_head(rh, head, vocab),
            "dart" | "swift" if rh == head => self.sole_module_type(lang, head, vocab),
            _ => None,
        }
    }

    /// Dart, Swift: the outside module `ty` is from: the only one the file
    /// imports, for a capitalized name the tree declares nowhere.
    fn sole_module_type(
        &self,
        lang: &str,
        ty: &str,
        vocab: &WorkspaceVocab,
    ) -> Option<String> {
        (ty.starts_with(char::is_uppercase)
            && !vocab
                .declared_types
                .get(lang)
                .is_some_and(|t| t.contains(ty)))
        .then(|| self.sole_module.clone())
        .flatten()
    }

    /// Whether a field declared `ty` in this file holds a value of a type
    /// from outside the tree: its name is bound by an import of an outside
    /// module, or (C#, whose `using` names no type) the tree declares no
    /// type of the name.
    fn outside_type(&self, lang: &str, ty: &str, vocab: &WorkspaceVocab) -> bool {
        match self.bound.get(leading_ident(ty)) {
            Some(b) => {
                b.external
                    && !(lang == "python"
                        && cgg_core::stdlib::is_py_open_type_module(&b.module))
            }
            None => match lang {
                "csharp" => {
                    !self.cs_using_roots.is_empty()
                        && !vocab.cs_types.contains(leading_ident(ty))
                }
                "dart" | "swift" => self.sole_module_type(lang, ty, vocab).is_some(),
                _ => false,
            },
        }
    }

    /// Scala: `math.ceil(x)`, `scala.util.Try(…)`, `java.util.UUID.
    /// randomUUID()` — a receiver headed by a package every Scala file
    /// sees without an import (`cgg_core::stdlib::SCALA_IMPLICIT_PACKAGES`),
    /// when nothing binds that name — a parameter or local in scope (the
    /// caller checked), a definition of the file, a member `val` of some
    /// Scala type, a package segment, a class or object of the tree. Any other dotted receiver goes through the
    /// Java/Kotlin package reading.
    fn scala_package_head(
        &self,
        rh: &str,
        head: &str,
        vocab: &WorkspaceVocab,
    ) -> Option<String> {
        if cgg_core::stdlib::SCALA_IMPLICIT_PACKAGES.contains(&head)
            && rh.split('.').all(is_ident)
            && !self.own_defs.contains(head)
            && !vocab.jvm_segments.contains(head)
            && !vocab.scala_owners.contains(head)
        {
            return Some(if cgg_core::stdlib::SCALA_ROOT_PACKAGES.contains(&head) {
                head.to_string()
            } else {
                format!("scala.{head}")
            });
        }
        self.jvm_package_head("scala", rh, head, vocab)
    }

    /// `java.lang.Integer.compare()`, `org.apache.x.Y.m()`,
    /// `kotlinx.coroutines.runBlocking {}`: a receiver written as a
    /// package path. Only a head that is some package root this file or
    /// the tree names (or a standard-library root) can start one — a
    /// lowercase local variable cannot be told from a package otherwise.
    fn jvm_package_head(
        &self,
        lang: &str,
        rh: &str,
        head: &str,
        vocab: &WorkspaceVocab,
    ) -> Option<String> {
        if !rh.contains('.') || !head.starts_with(char::is_lowercase) {
            return None;
        }
        let segs: Vec<&str> = rh.split('.').collect();
        if !segs.iter().all(|s| is_ident(s)) {
            return None;
        }
        let pkg_len = segs
            .iter()
            .take_while(|s| s.starts_with(char::is_lowercase))
            .count();
        let typed = pkg_len < segs.len();
        let std_root =
            cgg_core::stdlib::stdlib_names(lang).is_some_and(|s| s.contains(head));
        let file_root = self.jvm_roots.contains(head);
        let ws_root = vocab.jvm_roots.contains(head);
        let package_like = if typed {
            // `pkg.Type`: a lowercase run then a type is a package path.
            std_root || file_root || ws_root
        } else {
            // All lowercase: `app.config` could be a variable chain, so
            // only a root the tree itself never declares qualifies.
            (std_root || file_root) && !ws_root
        };
        if !package_like || pkg_len == 0 {
            return None;
        }
        let pkg = segs[..pkg_len].join(".");
        (!vocab.jvm_workspace(&pkg)).then_some(pkg)
    }

    /// `System.IO.Path.GetTempPath()`: a dotted receiver headed by the
    /// root of a namespace this file `using`s (or a standard-library
    /// root) that no workspace namespace shares.
    fn cs_namespace_head(
        &self,
        rh: &str,
        head: &str,
        vocab: &WorkspaceVocab,
    ) -> Option<String> {
        if !rh.contains('.') || vocab.cs_roots.contains(head) {
            return None;
        }
        let std_root =
            cgg_core::stdlib::stdlib_names("csharp").is_some_and(|s| s.contains(head));
        if !(std_root || self.cs_using_roots.contains(head)) {
            return None;
        }
        let segs: Vec<&str> = rh.split('.').collect();
        if !segs.iter().all(|s| is_ident(s)) {
            return None;
        }
        (!vocab.cs_workspace(rh)).then(|| head.to_string())
    }

    /// C#: whether a workspace callable's type lives in a namespace a bare
    /// type name written in this file can reach. Unknown namespaces
    /// (a file that declares none) are visible.
    pub(crate) fn cs_candidate_visible(
        &self,
        vocab: &WorkspaceVocab,
        file: FileId,
        qualified_name: &str,
    ) -> bool {
        let Some(declared) = vocab.cs_file_namespaces.get(&file) else {
            return true;
        };
        // A block namespace prefixes the qualified name; a file-scoped one
        // does not, but is then the file's only namespace.
        let ns = declared
            .iter()
            .filter(|n| {
                qualified_name
                    .strip_prefix(n.as_str())
                    .is_some_and(|r| r.starts_with('.'))
            })
            .max_by_key(|n| n.len())
            .or_else(|| (declared.len() == 1).then(|| &declared[0]));
        match ns {
            Some(ns) => self.cs_visible.contains(ns.as_str()),
            None => true,
        }
    }
}

/// A receiver written as a name path — `requests`, `np.linalg`,
/// `ImmutableMap.Builder<K, V>`, `boost::algorithm` — rather than an
/// expression that computes a value (`zap.S()`, `` sql`…` ``, `a[0]`).
fn is_path_shaped(rh: &str) -> bool {
    let mut depth = 0i32;
    for c in rh.chars() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            _ if depth > 0 => {}
            c if c.is_alphanumeric() || matches!(c, '_' | '$' | '.' | ':') => {}
            _ => return false,
        }
    }
    depth == 0
}

/// The leading identifier of a receiver expression (`axios` in
/// `axios.create()`, `zap` in `zap.S()`).
/// A receiver whose member is reached through `super` (`super`, `super()`,
/// `X.super`): the super-resolution step owns it, never a module head.
fn super_like(rh: &str) -> bool {
    let rh = rh.trim();
    rh == "super" || rh.starts_with("super(") || rh.ends_with(".super")
}

fn leading_ident(rh: &str) -> &str {
    let end = rh
        .char_indices()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$'))
        .map_or(rh.len(), |(i, _)| i);
    &rh[..end]
}

fn is_ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !s.starts_with(|c: char| c.is_ascii_digit())
}

/// `Foo<T>` → `Foo`; whitespace trimmed.
fn bare_scope(s: &str) -> &str {
    s.split('<').next().unwrap_or(s).trim()
}

/// The npm package a bare specifier names: `@scope/name` or `name`.
pub(crate) fn npm_package_of(spec: &str) -> &str {
    let mut it = spec.match_indices('/');
    if spec.starts_with('@') {
        it.next();
    }
    match it.next() {
        Some((i, _)) => &spec[..i],
        None => spec,
    }
}

/// The package part of a JVM import path: the lowercase segments before
/// the first type (`org.apache.commons.lang3` of
/// `org.apache.commons.lang3.StringUtils`), or everything but the last
/// segment when no segment is a type (a Kotlin top-level function).
fn jvm_package_of(path: &str) -> &str {
    let mut end = 0usize;
    let mut typed = false;
    for (i, seg) in path.split('.').enumerate() {
        if seg.starts_with(char::is_uppercase) {
            typed = true;
            break;
        }
        end += seg.len() + usize::from(i > 0);
    }
    if typed {
        &path[..end]
    } else {
        path.rsplit_once('.').map_or("", |(p, _)| p)
    }
}

/// The names a Scala import binds, as `(local name, imported path)`:
/// `a.b.C` binds `C`; `a.b.{C, D => E}` binds `C` and `E` (as `a.b.D`);
/// a wildcard (`a.b._`, `a.b.*`, `{_}`) and a hiding selector (`D => _`)
/// bind nothing by name. The plugin keeps the import's text with its
/// whitespace removed.
pub(crate) fn scala_import_bindings(path: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    // `import a.b, c.d`: several imports in one clause.
    for clause in split_top_commas(path) {
        let clause = clause.trim();
        if let Some((prefix, sel)) = clause.split_once(".{") {
            for item in sel.trim_end_matches('}').split(',') {
                let item = item.trim();
                match item.split_once("=>") {
                    Some((_, to)) if to.trim() == "_" => {}
                    Some((from, to)) => out.push((
                        to.trim().to_string(),
                        format!("{prefix}.{}", from.trim()),
                    )),
                    None if item == "_" || item == "*" || item.is_empty() => {}
                    None => out.push((item.to_string(), format!("{prefix}.{item}"))),
                }
            }
            continue;
        }
        if clause.ends_with("._") || clause.ends_with(".*") {
            continue;
        }
        if let Some((_, last)) = clause.rsplit_once('.') {
            out.push((last.to_string(), clause.to_string()));
        }
    }
    out.retain(|(l, p)| is_ident(l) && p.split('.').all(is_ident));
    out
}

/// `s` split at the commas outside every `{…}`.
pub(crate) fn split_top_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    for (i, c) in s.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// The name a Go import binds when it has no alias: the package name,
/// which by near-universal convention is the last path element without a
/// major-version suffix (`…/v2`, `yaml.v3`) or a `go-` prefix.
pub(crate) fn go_package_name(path: &str) -> String {
    let mut segs: Vec<&str> = path.split('/').collect();
    let mut last = segs.pop().unwrap_or(path);
    let is_major = |s: &str| {
        s.len() >= 2 && s.starts_with('v') && s[1..].chars().all(|c| c.is_ascii_digit())
    };
    if is_major(last)
        && let Some(prev) = segs.pop()
    {
        last = prev;
    }
    if let Some((stem, ver)) = last.rsplit_once('.')
        && is_major(ver)
    {
        last = stem;
    }
    last.strip_prefix("go-").unwrap_or(last).to_string()
}

/// Every ancestor of a dotted name, and the name itself.
fn insert_prefixes(dotted: &str, out: &mut HashSet<String>) {
    let mut cut = dotted;
    out.insert(cut.to_string());
    while let Some((head, _)) = cut.rsplit_once('.') {
        out.insert(head.to_string());
        cut = head;
    }
}

fn normal_components(p: &Path) -> Vec<String> {
    p.components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str().map(str::to_string),
            _ => None,
        })
        .collect()
}

/// The dotted module paths a Python file is importable under, for
/// [`WorkspaceVocab::declares_import`].
fn py_module_keys(
    path: &Path,
    package_dirs: &HashSet<String>,
    out: &mut HashSet<String>,
) {
    let mut segs = normal_components(path);
    let Some(last) = segs.pop() else {
        return;
    };
    let dir = segs.join("/");
    let stem = last.strip_suffix(".py").unwrap_or(&last);
    let top_dir = if stem == "__init__" {
        // The package itself: `a/b/__init__.py` is `a.b`.
        segs.len()
            .checked_sub(1)
            .map(|n| segs[..n].join("/"))
            .unwrap_or_default()
    } else {
        segs.push(stem.to_string());
        dir
    };
    for i in 0..segs.len().saturating_sub(1) {
        out.insert(segs[i..].join("."));
    }
    // A module whose directory is no package is importable by its bare
    // name (a source root: `src/agents/` beside no `src/__init__.py`).
    if let Some(name) = segs.last()
        && !package_dirs.contains(&top_dir)
    {
        out.insert(name.clone());
    }
}

/// Directory names along `path`, plus its file stem.
fn path_names(path: &Path, out: &mut HashSet<String>) {
    if let Some(dir) = path.parent() {
        out.extend(normal_components(dir));
    }
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        // `component.test.ts`, `index.d.ts` — the module is the first dot;
        // a loader that names modules by their last dots (`humhub.client.js`
        // required as `client`, `humhub.ui.loader.js` as `ui.loader`) reads
        // a dot suffix.
        out.insert(stem.split('.').next().unwrap_or(stem).to_string());
        let mut rest = stem;
        loop {
            out.insert(rest.to_string());
            match rest.split_once('.') {
                Some((_, tail)) if !tail.is_empty() => rest = tail,
                _ => break,
            }
        }
    }
}

/// Whether `f` is a view template a plugin reads through a rewrite, by its
/// language and extension.
pub(crate) fn is_view_template(f: &FileFacts) -> bool {
    let ext = f
        .path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match f.language.as_str() {
        "python" => !matches!(ext.as_str(), "py" | "pyi" | "pyw" | "pyx" | "ipynb" | ""),
        "java" => matches!(ext.as_str(), "jsp" | "jspf" | "jspx" | "tag" | "tagx"),
        "csharp" => ext == "cshtml",
        "ruby" => matches!(ext.as_str(), "haml" | "erb" | "rhtml"),
        "elixir" => matches!(ext.as_str(), "eex" | "heex" | "leex"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npm_package_names() {
        assert_eq!(npm_package_of("axios"), "axios");
        assert_eq!(npm_package_of("lodash/debounce"), "lodash");
        assert_eq!(npm_package_of("@tryghost/errors"), "@tryghost/errors");
        assert_eq!(npm_package_of("@scope/pkg/sub/x"), "@scope/pkg");
    }

    #[test]
    fn jvm_package_parts() {
        assert_eq!(
            jvm_package_of("org.apache.commons.lang3.StringUtils"),
            "org.apache.commons.lang3"
        );
        assert_eq!(jvm_package_of("com.acme.Outer.Inner"), "com.acme");
        assert_eq!(
            jvm_package_of("kotlinx.coroutines.runBlocking"),
            "kotlinx.coroutines"
        );
        assert_eq!(jvm_package_of("single"), "");
    }

    #[test]
    fn go_package_names() {
        assert_eq!(go_package_name("github.com/google/uuid"), "uuid");
        assert_eq!(go_package_name("github.com/go-redis/redis/v8"), "redis");
        assert_eq!(go_package_name("gopkg.in/yaml.v3"), "yaml");
        assert_eq!(go_package_name("github.com/mattn/go-sqlite3"), "sqlite3");
        assert_eq!(go_package_name("fmt"), "fmt");
    }

    fn facts(lang: &str, path: &str, imports: &[(&str, &str, &str)]) -> FileFacts {
        let mut f = FileFacts::new(FileId::new(0), std::path::PathBuf::from(path), lang);
        f.imports = imports
            .iter()
            .map(|(k, p, a)| cgg_core::ImportRecord {
                scope: None,
                kind: (*k).into(),
                path: (*p).into(),
                alias: (*a).into(),
                site_line: 1,
                site_byte: 0,
            })
            .collect();
        f
    }

    // Framework detection's in-tree test is strict: the tree's own
    // `agents` package is in-tree, a `proj/celery.py` (importable only as
    // `proj.celery`) does not make `celery` the tree's.
    #[test]
    fn declares_import_is_strict_about_what_the_tree_names() {
        let mut pkgs = vec![
            facts("python", "src/__init__.py", &[]),
            facts("python", "src/agents/__init__.py", &[]),
            facts("python", "src/agents/documenter.py", &[]),
            facts("python", "proj/__init__.py", &[]),
            facts("python", "proj/celery.py", &[]),
            facts("python", "lib/mypkg/__init__.py", &[]),
            facts(
                "rust",
                "crates/app/src/lib.rs",
                &[("crate-root", "my_app", "")],
            ),
        ];
        let mut java = facts("java", "A.java", &[]);
        java.packages = vec!["org.example.shop".into()];
        let mut cs = facts("csharp", "A.cs", &[]);
        cs.packages = vec!["Contoso.Api".into()];
        let mut go = facts("go", "main.go", &[]);
        go.packages = vec!["github.com/acme/svc".into()];
        let mut js = facts("typescript", "src/a.ts", &[]);
        js.packages = vec!["@acme/ui".into()];
        pkgs.extend([java, cs, go, js]);
        let v = WorkspaceVocab::build(&Graph::new(), &pkgs);
        assert!(v.declares_import("python", "agents.documenter"));
        assert!(v.declares_import("python", "src.agents"));
        assert!(v.declares_import("python", "mypkg"), "a top-level package");
        assert!(
            !v.declares_import("python", "agents"),
            "only as `src.agents`"
        );
        assert!(!v.declares_import("python", "celery"));
        assert!(v.declares_import("python", "proj.celery"));
        assert!(v.declares_import("java", "org.example.shop.Cart"));
        assert!(!v.declares_import("java", "org.springframework.web.Get"));
        assert!(!v.declares_import("java", "org.example"));
        assert!(v.declares_import("csharp", "Contoso.Api.Models"));
        assert!(!v.declares_import("csharp", "Contoso"));
        assert!(v.declares_import("go", "github.com/acme/svc/internal/x"));
        assert!(!v.declares_import("go", "github.com/acme/svcx"));
        assert!(v.declares_import("typescript", "@acme/ui/button"));
        assert!(v.declares_import("typescript", "@/lib/ai"));
        assert!(!v.declares_import("typescript", "ai"));
        assert!(v.declares_import("rust", "my_app::tools"));
        assert!(!v.declares_import("rust", "rig::tool::Tool"));
    }

    fn call(name: &str, recv: &str) -> RefRecord {
        RefRecord {
            name: name.into(),
            receiver_hint: recv.into(),
            ..Default::default()
        }
    }

    #[test]
    fn path_shaped_receivers() {
        assert!(is_path_shaped("requests"));
        assert!(is_path_shaped("np.linalg"));
        assert!(is_path_shaped("ImmutableMap.Builder<K, V>"));
        assert!(is_path_shaped("boost::algorithm"));
        assert!(!is_path_shaped("zap.S()"));
        assert!(!is_path_shaped("sql`x`"));
        assert!(!is_path_shaped("a[0]"));
        assert!(!is_path_shaped("Foo<Bar"));
    }

    #[test]
    fn chained_calls_are_refused_only_off_a_module_binding() {
        let vocab = WorkspaceVocab::default();
        let py = facts(
            "python",
            "app/main.py",
            &[
                ("import", "requests", ""),
                ("from-import", "typing", "cast"),
            ],
        );
        let h = FileHeads::build(&py, &vocab);
        assert_eq!(
            h.external_head("python", &call("json", "requests.get(u)"), &vocab),
            Some("requests".into())
        );
        // `cast(Foo, x)` is an imported *function*; its result can be a
        // workspace value.
        assert_eq!(
            h.external_head("python", &call("run", "cast(Foo, x)"), &vocab),
            None
        );
        let java = facts(
            "java",
            "A.java",
            &[("from-import", "org.mockito.Mockito.verify", "verify")],
        );
        let h = FileHeads::build(&java, &vocab);
        assert_eq!(
            h.external_head("java", &call("run", "verify(m)"), &vocab),
            None
        );
        assert_eq!(
            h.external_head("java", &call("verify", ""), &vocab),
            Some("org.mockito".into())
        );
    }

    #[test]
    fn a_bare_name_the_file_defines_is_never_refused() {
        let vocab = WorkspaceVocab::default();
        let mut f = facts("javascript", "a.min.js", &[("import", "tty", "b")]);
        f.definitions.push(cgg_core::DefRecord {
            simple_name: "b".into(),
            qualified_name: "b".into(),
            ..Default::default()
        });
        let h = FileHeads::build(&f, &vocab);
        assert_eq!(h.external_head("javascript", &call("b", ""), &vocab), None);
    }

    #[test]
    fn js_path_aliases_and_workspace_packages_are_not_external() {
        let mut ws = facts("typescript", "src/libs/actions/Policy/Policy.ts", &[]);
        ws.packages = vec!["@acme/app".into(), "@userActions/*".into(), "@/".into()];
        let vocab = WorkspaceVocab::build(&Graph::new(), &[ws]);
        for spec in [
            "@userActions/Policy/Policy",
            "@acme/app",
            "@acme/app/sub",
            "@/x",
            "./y",
        ] {
            assert!(vocab.js_workspace(spec), "{spec}");
        }
        // SvelteKit `$lib`, a NODE_PATH `require('Policy.js')`, a loader
        // module named by a file's dot suffix (`humhub.ui.loader.js`).
        let mut more = facts("javascript", "static/js/humhub.ui.loader.js", &[]);
        more.packages = vec![];
        let vocab2 = WorkspaceVocab::build(&Graph::new(), &[more]);
        for spec in ["$lib/utils", "humhub.js", "ui.loader", "loader"] {
            assert!(vocab2.js_workspace(spec), "{spec}");
        }
        for spec in ["axios", "@tryghost/errors", "node:fs", "@acme/other"] {
            assert!(!vocab.js_workspace(spec), "{spec}");
        }
    }

    #[test]
    fn csharp_using_inside_a_namespace_is_relative_to_it() {
        let mut lib = facts("csharp", "Lib.cs", &[]);
        lib.file = FileId::new(1);
        lib.packages = vec!["MediatR.Pipeline".into()];
        let mut caller = facts("csharp", "T.cs", &[("using", "Pipeline", "")]);
        caller.packages = vec!["MediatR.Tests".into()];
        let vocab = WorkspaceVocab::build(&Graph::new(), &[lib, caller.clone()]);
        let h = FileHeads::build(&caller, &vocab);
        assert!(h.cs_candidate_visible(&vocab, FileId::new(1), "State.SetHandled"));
    }

    #[test]
    fn scala_import_bindings_follow_selectors() {
        let b = |p: &str| scala_import_bindings(p);
        assert_eq!(
            b("org.apache.X"),
            vec![("X".to_string(), "org.apache.X".to_string())]
        );
        assert_eq!(
            b("a.b.{C,D=>E,F=>_,_}"),
            vec![
                ("C".to_string(), "a.b.C".to_string()),
                ("E".to_string(), "a.b.D".to_string()),
            ]
        );
        assert!(b("a.b._").is_empty());
        assert_eq!(
            b("scala.collection.mutable"),
            vec![(
                "mutable".to_string(),
                "scala.collection.mutable".to_string()
            )]
        );
    }

    #[test]
    fn leading_identifier_of_a_receiver() {
        assert_eq!(leading_ident("axios"), "axios");
        assert_eq!(leading_ident("zap.S()"), "zap");
        assert_eq!(leading_ident("$http.get"), "$http");
        assert_eq!(leading_ident("(a).b"), "");
    }
}
