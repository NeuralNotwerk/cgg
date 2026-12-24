//! Library values another in-tree file binds (`imported-receiver`).
//!
//! `hub = fancyfw.Hub()` in `core.py` is followed by the receiver pass
//! inside `core.py` only. A file that imports it (`from core import hub`,
//! `import * as core from './core'`, a Go package's `var`, a JVM type's
//! static field) calls the same library object, and this module reads
//! the import back to the file binding the name, with the resolver's own
//! module lookups ([`ModuleIndex`], [`FileModules`]), and asks that
//! file's receiver follower what the name holds there
//! ([`Receivers::exported_value`], [`Receivers::member_value`]).
//!
//! The declaring file's binding must be its one binding of the name,
//! outside every definition; a re-export (`from .core import hub` in an
//! `__init__.py`, `export { hub } from './core'`) is followed through at
//! most [`MAX_HOPS`] files, guarded against cycles. Several copies of
//! the declaring module (vendored, per-platform) must agree. Nothing
//! here is ever `high`, and nothing is read by a resolver: the pass runs
//! after the graph is final.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use cgg_core::FileFacts;
use cgg_core::audit::AuditFileRecord;
use cgg_core::externals::ExternalEvidence;
use cgg_core::graph::Graph;
use cgg_core::ids::FileId;

use super::receivers::{Origin, Receivers, Value};
use super::{FileCtx, Pass};
use crate::modules::{FileModules, JsExportHop, JsImportOf, ModuleIndex};

/// How many files a value is followed through (re-exports included).
const MAX_HOPS: u32 = 4;

/// Languages whose types' static members are read through the type's
/// name from another file (`Core.CLIENT.newCall()`).
const TYPE_MEMBER_LANGS: &[&str] = &[
    "java", "kotlin", "scala", "groovy", "csharp", "swift", "dart",
];

/// The cross-file lookup the receiver follower asks.
pub(super) trait CrossFile {
    /// The library value `head` names in `file` through another in-tree
    /// file, followed by `members` as written; `bind` is the module of
    /// the tree's own import binding `head`, `None` when no import binds
    /// it. Returns the value and how many of `members` the lookup read.
    fn value(
        &self,
        file: &FileFacts,
        head: &str,
        members: &[String],
        bind: Option<&str>,
    ) -> Option<(Origin, usize)>;

    /// Whether `lang`'s in-tree classes are followed (the methods below
    /// answer `None` for any other).
    fn reads(&self, lang: &str) -> bool;

    /// The in-tree class `name` means in `file`: its own, or one an
    /// import binds.
    fn class(&self, file: &FileFacts, name: &str) -> Option<(FileId, String)>;

    /// What a member of an in-tree class holds: a field's value, or what
    /// a method (`called`) or a property declares it returns, the class's
    /// own or an in-tree base's. The class is `class` of `at`, or the one
    /// that name means in `file`.
    fn member(
        &self,
        file: &FileFacts,
        class: &str,
        at: Option<FileId>,
        name: &str,
        called: bool,
    ) -> Option<Value>;

    /// Whether a class attribute of the Python class `class` made by
    /// `library` may declare a field rather than hold the value: the class
    /// extends that library, or something unknown.
    fn declares_fields(&self, file: &FileFacts, class: &str, library: &str) -> bool;

    /// What the in-tree function `name` means in `file` declares it
    /// returns.
    fn function_result(&self, file: &FileFacts, name: &str) -> Option<Value>;

    /// The library class a method called on an in-tree class is inherited
    /// from (`inherited-member`); `bases_only`: called through `super`.
    fn inherited(
        &self,
        file: &FileFacts,
        class: &str,
        at: Option<FileId>,
        method: &str,
        bases_only: bool,
    ) -> Option<Origin>;

    /// Where the one method `name` of the in-tree class `class` (as in
    /// [`Self::member`]), its own or an in-tree base's, is declared: file
    /// and first byte. `name` the class's own: its constructor.
    fn method_at(
        &self,
        file: &FileFacts,
        class: &str,
        at: Option<FileId>,
        name: &str,
    ) -> Option<(FileId, u32)>;

    /// Python: where the function `name` a file takes through `from m
    /// import *`, and no other way, is declared.
    fn star_function(&self, file: &FileFacts, name: &str) -> Option<(FileId, u32)>;

    /// [`Self::inherited`] for a Java call written bare in `class`, which
    /// a class around `class` could supply too.
    fn inherited_bare(
        &self,
        file: &FileFacts,
        class: &str,
        method: &str,
    ) -> Option<Origin>;
}

/// A declaring file, as the receiver follower reads it.
pub(super) struct View<'a> {
    pub(super) ctx: FileCtx<'a>,
    pub(super) rv: Receivers<'a>,
}

/// The run-wide lookup, built lazily: nothing is indexed until a
/// receiver reaches a name another file binds.
pub(super) struct Imported<'a> {
    pass: &'a Pass,
    graph: &'a Graph,
    pub(super) facts: &'a [FileFacts],
    pub(super) by_file: HashMap<FileId, &'a FileFacts>,
    records: HashMap<FileId, &'a AuditFileRecord>,
    modix: OnceCell<ModuleIndex<'a>>,
    file_mods: RefCell<HashMap<FileId, Rc<FileModules>>>,
    views: RefCell<HashMap<FileId, Option<Rc<View<'a>>>>>,
    memo: RefCell<HashMap<(FileId, String), Option<Origin>>>,
    /// `(language, type, member)` → the files binding that member.
    members: OnceCell<HashMap<(String, String, String), Vec<FileId>>>,
    /// Each file's binding targets.
    targets: OnceCell<HashMap<FileId, HashSet<&'a str>>>,
    /// `(language, package)` → its files, for the languages whose
    /// package-level names are in scope across files.
    packages: OnceCell<HashMap<(&'static str, String), Vec<FileId>>>,
    /// Lookups under way, for cycles (`a` re-exports `b`'s, `b` `a`'s).
    active: RefCell<HashSet<(FileId, String)>>,
    hops: Cell<u32>,
    /// The tree's classes, for the methods they inherit.
    pub(super) classes: OnceCell<super::classes::Classes>,
    /// The library class each method called on an in-tree class is
    /// inherited from; the flag: called through `super`.
    pub(super) inherited:
        RefCell<HashMap<(super::classes::ClassKey, String, bool), Option<Origin>>>,
}

impl<'a> Imported<'a> {
    pub(super) fn new(
        pass: &'a Pass,
        graph: &'a Graph,
        facts: &'a [FileFacts],
        records: &'a [AuditFileRecord],
    ) -> Self {
        Imported {
            pass,
            graph,
            facts,
            by_file: facts.iter().map(|f| (f.file, f)).collect(),
            records: records.iter().map(|r| (r.file, r)).collect(),
            modix: OnceCell::new(),
            file_mods: RefCell::new(HashMap::new()),
            views: RefCell::new(HashMap::new()),
            memo: RefCell::new(HashMap::new()),
            members: OnceCell::new(),
            targets: OnceCell::new(),
            packages: OnceCell::new(),
            active: RefCell::new(HashSet::new()),
            hops: Cell::new(0),
            classes: OnceCell::new(),
            inherited: RefCell::new(HashMap::new()),
        }
    }

    pub(super) fn modix(&self) -> &ModuleIndex<'a> {
        self.modix.get_or_init(|| {
            let _s = cgg_core::profile::span("post::externals::imported-index");
            ModuleIndex::build(self.graph, self.facts, &self.pass.vocab)
        })
    }

    pub(super) fn file_mods(&self, f: &FileFacts) -> Rc<FileModules> {
        if let Some(m) = self.file_mods.borrow().get(&f.file) {
            return m.clone();
        }
        let m = Rc::new(FileModules::build(self.modix(), f, &self.pass.vocab));
        self.file_mods.borrow_mut().insert(f.file, m.clone());
        m
    }

    pub(super) fn view(&self, file: FileId) -> Option<Rc<View<'a>>> {
        if let Some(v) = self.views.borrow().get(&file) {
            return v.clone();
        }
        let v = (|| {
            let f = *self.by_file.get(&file)?;
            let rec = *self.records.get(&file)?;
            if !super::receivers::follows(&f.language) {
                return None;
            }
            Some(Rc::new(View {
                // The module-level imports only: a scoped one binds
                // nothing a module-level name holds.
                ctx: self.pass.file_ctx(f, Some(&[])),
                rv: Receivers::build(f, rec),
            }))
        })();
        self.views.borrow_mut().insert(file, v.clone());
        v
    }

    /// Run `f` one hop deeper, refusing past [`MAX_HOPS`] or a lookup
    /// already under way.
    pub(super) fn hop<T>(
        &self,
        key: (FileId, String),
        f: impl FnOnce() -> Option<T>,
    ) -> Option<T> {
        if self.hops.get() >= MAX_HOPS || !self.active.borrow_mut().insert(key.clone()) {
            return None;
        }
        self.hops.set(self.hops.get() + 1);
        let out = f();
        self.hops.set(self.hops.get() - 1);
        self.active.borrow_mut().remove(&key);
        out
    }

    /// What module-level `name` of `file` holds (memoized).
    fn value_in(&self, file: FileId, name: &str) -> Option<Origin> {
        let key = (file, name.to_string());
        if let Some(v) = self.memo.borrow().get(&key) {
            return v.clone();
        }
        let v = self.hop(key.clone(), || {
            let view = self.view(file)?;
            view.rv.exported_value(&view.ctx, name, Some(self))
        });
        // A lookup a cycle or the hop limit cut short is not memoized:
        // from another start it may complete.
        if self.active.borrow().is_empty() || v.is_some() {
            self.memo.borrow_mut().insert(key, v.clone());
        }
        v
    }

    /// The one value every file of `files` binding `name` agrees on:
    /// copies of one module must all hold the same library value.
    fn agreed(&self, files: &[FileId], name: &str) -> Option<Origin> {
        let mut out: Option<Origin> = None;
        for &f in files {
            let v = self.value_in(f, name)?;
            match &out {
                None => out = Some(v),
                Some(o) if same(o, &v) => {}
                Some(_) => return None,
            }
        }
        out
    }

    /// Of `files`, those whose bindings name `key` at all.
    fn binding(&self, files: &[FileId], key: &str) -> Vec<FileId> {
        let targets = self.targets.get_or_init(|| {
            self.facts
                .iter()
                .filter(|f| !f.receiver_bindings.is_empty())
                .map(|f| {
                    let t = f
                        .receiver_bindings
                        .iter()
                        .map(|b| b.target.as_str())
                        .collect();
                    (f.file, t)
                })
                .collect()
        });
        let mut out: Vec<FileId> = files
            .iter()
            .copied()
            .filter(|f| targets.get(f).is_some_and(|t| t.contains(key)))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// The files of `lang` declaring `package` (Kotlin's `package`
    /// clause, a Rust file's module path).
    fn package_files(&self, lang: &'static str, package: &str) -> &[FileId] {
        let index = self.packages.get_or_init(|| {
            let mut m: HashMap<(&'static str, String), Vec<FileId>> = HashMap::new();
            for f in self.facts {
                match f.language.as_str() {
                    "kotlin" => {
                        for p in &f.packages {
                            m.entry(("kotlin", p.clone())).or_default().push(f.file);
                        }
                    }
                    "rust" => {
                        if let Some(p) = f.module_path.as_deref() {
                            m.entry(("rust", p.to_string())).or_default().push(f.file);
                        }
                    }
                    _ => {}
                }
            }
            m
        });
        index
            .get(&(lang, package.to_string()))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn python(
        &self,
        f: &FileFacts,
        head: &str,
        members: &[String],
    ) -> Option<(Origin, usize)> {
        let fm = self.file_mods(f);
        let abs = fm.py_binding(head)?;
        let abs_segs: Vec<String> = abs.split('.').map(str::to_string).collect();
        let mut segs = abs_segs.clone();
        segs.extend(members.iter().cloned());
        let (files, k) = self.modix().py_module_split(f.file, &segs)?;
        // The name the module binds: the segment after the module, at
        // or past the last one the import itself names.
        let name = segs.get(k)?;
        let used = (k + 1).checked_sub(abs_segs.len())?;
        let mut files = files;
        files.sort();
        self.agreed(&files, name).map(|o| (o, used))
    }

    fn js(
        &self,
        f: &FileFacts,
        head: &str,
        members: &[String],
    ) -> Option<(Origin, usize)> {
        let fm = self.file_mods(f);
        let (kind, target) = fm.js_binding(head)?;
        let (name, used) = match kind {
            JsImportOf::Named(orig) => (orig, 0),
            JsImportOf::Namespace => (members.first()?.clone(), 1),
        };
        self.js_export(target, &name).map(|o| (o, used))
    }

    /// What JS/TS module `file` exports as `name`: its own binding, a
    /// CommonJS `exports.name = …`, or through a rename or re-export.
    fn js_export(&self, file: FileId, name: &str) -> Option<Origin> {
        if name == "default" {
            return None;
        }
        let own = self.binding(&[file], name);
        let cjs = format!("exports.{name}");
        let cjs_own = self.binding(&[file], &cjs);
        match (own.is_empty(), cjs_own.is_empty()) {
            (false, true) => return self.value_in(file, name),
            (true, false) => return self.value_in(file, &cjs),
            (false, false) => return None,
            (true, true) => {}
        }
        let hops = self.modix().js_export_hops(file, name);
        let [hop] = hops.as_slice() else {
            return None;
        };
        self.hop((file, format!("export:{name}")), || match hop {
            JsExportHop::Local(local) => self.value_in(file, local),
            JsExportHop::From(orig, files) => match files.as_slice() {
                [t] => self.js_export(*t, orig),
                _ => None,
            },
        })
    }

    fn go(
        &self,
        f: &FileFacts,
        head: &str,
        members: &[String],
        bind: Option<&str>,
    ) -> Option<(Origin, usize)> {
        let (files, name, used) = match bind {
            Some(_) => {
                let fm = self.file_mods(f);
                let path = fm.go_binding(head)?;
                let name = members.first()?;
                // Only an exported name is another package's.
                if !name.starts_with(char::is_uppercase) {
                    return None;
                }
                (self.modix().go_package_files(path), name.clone(), 1)
            }
            None => (
                self.modix().go_package_siblings(f.file),
                head.to_string(),
                0,
            ),
        };
        // The package's one file declaring the name.
        let [declaring] = self.binding(&files, &name)[..] else {
            return None;
        };
        self.value_in(declaring, &name).map(|o| (o, used))
    }

    fn lua(
        &self,
        f: &FileFacts,
        head: &str,
        members: &[String],
    ) -> Option<(Origin, usize)> {
        let fm = self.file_mods(f);
        let module = fm.lua_binding(head)?;
        let [file] = self.modix().lua_module_files(module)[..] else {
            return None;
        };
        let name = members.first()?;
        let target = self.by_file.get(&file)?;
        // `return { client = client }`, else a member of the table the
        // module returns (`M.client = …; return M`).
        let key = if let Some((_, local)) =
            target.module_returns.iter().find(|(k, _)| k == name)
        {
            local.clone()
        } else {
            let (_, table) = target.module_returns.iter().find(|(k, _)| k.is_empty())?;
            format!("{table}.{name}")
        };
        self.value_in(file, &key).map(|o| (o, 1))
    }

    /// A static member read through its type's name (`Core.CLIENT`): the
    /// one file of the language binding that member of a type so named.
    fn type_member(
        &self,
        lang: &str,
        head: &str,
        members: &[String],
    ) -> Option<(Origin, usize)> {
        let field = members.first()?;
        let index = self.members.get_or_init(|| {
            let mut m: HashMap<(String, String, String), Vec<FileId>> = HashMap::new();
            for f in self.facts {
                if !TYPE_MEMBER_LANGS.contains(&f.language.as_str()) {
                    continue;
                }
                for b in &f.receiver_bindings {
                    if let Some(field) = b.target.strip_prefix("this.")
                        && !b.owner.is_empty()
                    {
                        let v = m
                            .entry((
                                f.language.clone(),
                                b.owner.clone(),
                                field.to_string(),
                            ))
                            .or_default();
                        if v.last() != Some(&f.file) {
                            v.push(f.file);
                        }
                    }
                }
            }
            for v in m.values_mut() {
                v.sort();
                v.dedup();
            }
            m
        });
        let [file] = index
            .get(&(lang.to_string(), head.to_string(), field.clone()))?
            .as_slice()
        else {
            return None;
        };
        let key = (*file, format!("{head}.{field}"));
        self.hop(key, || {
            let view = self.view(*file)?;
            view.rv.member_value(&view.ctx, head, field, Some(self))
        })
        .map(|o| (o, 1))
    }

    /// Rust: a `static` another module declares, imported by `use`
    /// (`use crate::core::CLIENT`, renamed or not: the path names it):
    /// the one file of that module path declaring it.
    fn rust(&self, f: &FileFacts, bind: Option<&str>) -> Option<(Origin, usize)> {
        let m = bind?;
        let mut segs: Vec<&str> = m.split("::").filter(|s| !s.is_empty()).collect();
        let name = segs.pop()?;
        let own = f.module_path.as_deref()?;
        let own_segs: Vec<&str> = own.split("::").collect();
        let mut path: Vec<String> = Vec::new();
        for (i, s) in segs.iter().enumerate() {
            match (*s, i) {
                ("crate", 0) => path.push(own_segs.first()?.to_string()),
                ("self", 0) => path.extend(own_segs.iter().map(|s| s.to_string())),
                ("super", _) => {
                    if path.is_empty() && i == 0 {
                        path.extend(own_segs.iter().map(|s| s.to_string()));
                    }
                    path.pop()?;
                }
                _ => path.push(s.to_string()),
            }
        }
        let want = path.join("::");
        let files = self.package_files("rust", &want);
        let [declaring] = self.binding(files, name)[..] else {
            return None;
        };
        self.value_in(declaring, name).map(|o| (o, 0))
    }

    /// Kotlin: a top-level property of a package (`val client = …`),
    /// imported by name (`import com.ex.client`) or read from the same
    /// package.
    fn kotlin_top_level(
        &self,
        f: &FileFacts,
        head: &str,
        bind: Option<&str>,
    ) -> Option<(Origin, usize)> {
        let (package, name) = match bind {
            Some(m) => {
                let (pkg, name) = m.rsplit_once('.')?;
                // `import com.ex.Core.client`: an object's or companion's.
                let owner = pkg.strip_suffix(".Companion").unwrap_or(pkg);
                let owner = owner.rsplit('.').next().unwrap_or(owner);
                if owner.starts_with(char::is_uppercase) {
                    return self
                        .type_member("kotlin", owner, &[name.to_string()])
                        .map(|(o, _)| (o, 0));
                }
                (pkg.to_string(), name.to_string())
            }
            None => (f.packages.first()?.clone(), head.to_string()),
        };
        let files = self.package_files("kotlin", &package);
        let [declaring] = self.binding(files, &name)[..] else {
            return None;
        };
        self.value_in(declaring, &name).map(|o| (o, 0))
    }
}

/// Two readings of one value: the same library object.
fn same(a: &Origin, b: &Origin) -> bool {
    a.kind == b.kind && a.library == b.library && a.path == b.path
}

impl CrossFile for Imported<'_> {
    fn value(
        &self,
        file: &FileFacts,
        head: &str,
        members: &[String],
        bind: Option<&str>,
    ) -> Option<(Origin, usize)> {
        let lang = file.language.as_str();
        let found = match lang {
            "python" => bind.and_then(|_| self.python(file, head, members)),
            "javascript" | "typescript" => {
                bind.and_then(|_| self.js(file, head, members))
            }
            "go" => self.go(file, head, members, bind),
            "lua" => bind.and_then(|_| self.lua(file, head, members)),
            "rust" => self.rust(file, bind),
            _ if TYPE_MEMBER_LANGS.contains(&lang) => {
                if head.starts_with(char::is_uppercase) && !members.is_empty() {
                    // Kotlin's `Outer.Core.client` and
                    // `Core.Companion.client` are `Core.client`; a
                    // capitalized segment may be a constant instead
                    // (`Outer.Core.CLIENT`).
                    let types = members
                        .iter()
                        .take_while(|m| {
                            lang == "kotlin" && m.starts_with(char::is_uppercase)
                        })
                        .count();
                    (0..=types).rev().find_map(|n| {
                        let owner = members[..n]
                            .iter()
                            .rev()
                            .find(|m| *m != "Companion")
                            .map_or(head, String::as_str);
                        self.type_member(lang, owner, &members[n..])
                            .map(|(o, used)| (o, n + used))
                    })
                } else if lang == "kotlin" {
                    self.kotlin_top_level(file, head, bind)
                } else {
                    None
                }
            }
            _ => None,
        };
        found.map(|(mut o, used)| {
            o.evidence = ExternalEvidence::ImportedReceiver;
            (o, used)
        })
    }

    fn reads(&self, lang: &str) -> bool {
        super::classes::reads(lang)
    }

    fn class(&self, file: &FileFacts, name: &str) -> Option<(FileId, String)> {
        self.class_named(file, name)
    }

    fn member(
        &self,
        file: &FileFacts,
        class: &str,
        at: Option<FileId>,
        name: &str,
        called: bool,
    ) -> Option<Value> {
        self.class_member(self.class_at(file, class, at)?, name, called)
    }

    fn declares_fields(&self, file: &FileFacts, class: &str, library: &str) -> bool {
        self.class_named(file, class)
            .and_then(|k| self.outside_bases(&k, None, false))
            .is_none_or(|bases| bases.iter().any(|o| o.library == library))
    }

    fn function_result(&self, file: &FileFacts, name: &str) -> Option<Value> {
        self.function_value(file, name)
    }

    fn inherited(
        &self,
        file: &FileFacts,
        class: &str,
        at: Option<FileId>,
        method: &str,
        bases_only: bool,
    ) -> Option<Origin> {
        self.inherited_from(&self.class_at(file, class, at)?, method, bases_only)
    }

    fn method_at(
        &self,
        file: &FileFacts,
        class: &str,
        at: Option<FileId>,
        name: &str,
    ) -> Option<(FileId, u32)> {
        self.declared_method(self.class_at(file, class, at)?, name)
    }

    fn star_function(&self, file: &FileFacts, name: &str) -> Option<(FileId, u32)> {
        self.star_named(file, name)
    }

    fn inherited_bare(
        &self,
        file: &FileFacts,
        class: &str,
        method: &str,
    ) -> Option<Origin> {
        self.inherited_in_scope(file, class, method)
    }
}
