//! In-tree classes, as the receiver follower reads them: the methods they
//! inherit from a library (`inherited-member`), and the library values
//! their fields and methods hold.
//!
//! `class Repo(orm.Repository)` declares no `find_by`, so `self.find_by()`
//! and `Repo().find_by()` leave the tree through the base class. This
//! walks the class's bases, each read in the file that names it: an
//! in-tree base goes on, one an import from outside the tree binds ends
//! the walk at its library. The answer needs every base on the way to be
//! known, no class on the way (nor any in-tree subclass, whose override
//! `self` could reach) to declare the method or assign a field of its
//! name, and one library behind every outside base.
//!
//! Python, JavaScript/TypeScript and Java. Nothing here is ever `high`,
//! and no resolver reads it.

use std::collections::{HashMap, HashSet, VecDeque};

use cgg_core::externals::{ExternalEvidence, ExternalKind};
use cgg_core::ids::FileId;
use cgg_core::{DefRecord, DefVariant, FileFacts};

use super::imported::Imported;
use super::receivers::{Origin, Value};
use super::{Class, stdlib_library_name};
use crate::modules::{JsExportHop, JsImportOf};

/// How many classes one walk visits.
const MAX_CLASSES: usize = 64;

/// Whether the pass follows in-tree classes in `lang`.
pub(super) fn reads(lang: &str) -> bool {
    matches!(lang, "python" | "javascript" | "typescript" | "java")
}

/// JavaScript and TypeScript classes extend one another.
fn family(lang: &str) -> &str {
    if lang == "typescript" {
        "javascript"
    } else {
        lang
    }
}

pub(super) type ClassKey = (FileId, String);

struct Entry {
    bases: Vec<String>,
    /// Method name → its definitions' indices in the file.
    methods: HashMap<String, Vec<usize>>,
    /// TypeScript: method name → its return annotation, `None` when two
    /// disagree.
    results: HashMap<String, Option<String>>,
    /// Two classes of the file have this name.
    ambiguous: bool,
    /// The class it is nested in, when the qualified name says so.
    outer: Option<String>,
    qn: String,
}

/// The tree's classes, by file and simple name.
#[derive(Default)]
pub(super) struct Classes {
    at: HashMap<ClassKey, Entry>,
    /// Java: the files declaring a class of each name.
    java: HashMap<String, Vec<FileId>>,
    /// `(family, base's simple name)` → the classes naming it as a base.
    derived: HashMap<(String, String), Vec<ClassKey>>,
    /// The members assigned in each file (`this.x = …`).
    assigned: HashMap<FileId, HashSet<String>>,
    /// Functions no class holds, by file and name: their definitions'
    /// indices in the file.
    functions: HashMap<(FileId, String), Vec<usize>>,
    /// Java: the package each single-type import names a class in.
    imported: HashMap<(FileId, String), String>,
}

fn simple(qn: &str) -> &str {
    qn.rsplit(['.', ':', '#']).next().unwrap_or(qn)
}

/// What a definition's qualified name holds before its own name.
fn owner_of(d: &DefRecord) -> Option<&str> {
    d.qualified_name
        .strip_suffix(d.simple_name.as_str())
        .map(|o| o.trim_end_matches(['.', ':', '#']))
        .filter(|o| !o.is_empty())
}

fn is_method(v: DefVariant) -> bool {
    matches!(
        v,
        DefVariant::InherentMethod
            | DefVariant::TraitMethod
            | DefVariant::TraitDefaultMethod
            | DefVariant::Constructor
            | DefVariant::StaticMethod
            | DefVariant::ClassMethod
            | DefVariant::Property
    )
}

/// A base type without its type arguments; `None` for an expression
/// (`mixin(Base)`).
fn base_name(written: &str) -> Option<&str> {
    let b = written.split(['<', '[']).next().unwrap_or(written).trim();
    (!b.is_empty()
        && b.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '.')))
    .then_some(b)
}

impl Classes {
    fn build(facts: &[FileFacts]) -> Self {
        let mut out = Classes::default();
        for f in facts.iter().filter(|f| reads(&f.language)) {
            let mut declare = |qn: &str, bases: &[String]| {
                let name = simple(qn);
                if name.is_empty() {
                    return;
                }
                let outer = qn
                    .strip_suffix(name)
                    .map(|o| simple(o.trim_end_matches(['.', ':', '#'])))
                    .filter(|o| !o.is_empty())
                    .map(str::to_string);
                out.at
                    .entry((f.file, name.to_string()))
                    .and_modify(|e| {
                        if e.qn != qn || e.bases != bases {
                            e.ambiguous = true;
                        }
                    })
                    .or_insert_with(|| Entry {
                        bases: bases.to_vec(),
                        methods: HashMap::new(),
                        results: HashMap::new(),
                        ambiguous: false,
                        outer,
                        qn: qn.to_string(),
                    });
            };
            let recorded = matches!(f.language.as_str(), "python" | "java");
            for c in &f.classes {
                declare(&c.class_qn, &c.base_types);
            }
            // JavaScript and TypeScript record no class of their own: each
            // method carries its class's bases.
            if !recorded {
                for d in &f.definitions {
                    if let Some(owner) = owner_of(d)
                        && (is_method(d.variant) || !d.base_types.is_empty())
                    {
                        declare(owner, &d.base_types);
                    }
                }
            }
            for (i, d) in f.definitions.iter().enumerate() {
                let owner = owner_of(d).unwrap_or("");
                match out.at.get_mut(&(f.file, simple(owner).to_string())) {
                    Some(e) => {
                        if e.qn == owner {
                            e.methods.entry(d.simple_name.clone()).or_default().push(i);
                        }
                    }
                    None if d.is_nested_fn() || is_method(d.variant) => {}
                    None => out
                        .functions
                        .entry((f.file, d.simple_name.clone()))
                        .or_default()
                        .push(i),
                }
            }
            if f.language == "java" {
                for i in f.imports.iter().filter(|i| i.kind == "import") {
                    if let Some((package, name)) = i.path.rsplit_once('.') {
                        out.imported
                            .entry((f.file, name.to_string()))
                            .or_insert_with(|| package.to_string());
                    }
                }
            }
            for b in f.receiver_bindings.iter().filter(|b| b.decl) {
                if let Some(m) = b
                    .target
                    .strip_prefix("this.")
                    .and_then(|m| m.strip_suffix("()"))
                    && let Some(e) = out.at.get_mut(&(f.file, b.owner.clone()))
                {
                    e.results
                        .entry(m.to_string())
                        .and_modify(|t| {
                            if t.as_deref() != Some(b.declared.as_str()) {
                                *t = None;
                            }
                        })
                        .or_insert_with(|| Some(b.declared.clone()));
                }
            }
            let assigned: HashSet<String> = f
                .receiver_bindings
                .iter()
                .filter_map(|b| b.target.strip_prefix("this."))
                .map(str::to_string)
                .collect();
            out.assigned.insert(f.file, assigned);
        }
        let lang_of: HashMap<FileId, &str> = facts
            .iter()
            .map(|f| (f.file, f.language.as_str()))
            .collect();
        for (key, e) in &out.at {
            let lang = lang_of.get(&key.0).copied().unwrap_or("");
            if lang == "java" {
                out.java.entry(key.1.clone()).or_default().push(key.0);
            }
            for b in e.bases.iter().filter_map(|b| base_name(b)) {
                out.derived
                    .entry((family(lang).to_string(), simple(b).to_string()))
                    .or_default()
                    .push(key.clone());
            }
        }
        for v in out.java.values_mut() {
            v.sort();
        }
        for v in out.derived.values_mut() {
            v.sort();
        }
        out
    }

    fn declares(&self, key: &ClassKey, member: &str) -> bool {
        self.at
            .get(key)
            .is_some_and(|e| e.methods.contains_key(member))
            || self
                .assigned
                .get(&key.0)
                .is_some_and(|a| a.contains(member))
    }
}

/// What a base a class names is.
enum Base {
    Tree(ClassKey),
    Library(Box<Origin>),
    /// Nothing to inherit a method from.
    Bare,
    Unknown,
}

impl<'a> Imported<'a> {
    fn classes(&self) -> &Classes {
        self.classes.get_or_init(|| {
            let _s = cgg_core::profile::span("post::externals::class-index");
            Classes::build(self.facts)
        })
    }

    /// The class `class` of `at`, or the one the name means in `file`.
    pub(super) fn class_at(
        &self,
        file: &FileFacts,
        class: &str,
        at: Option<FileId>,
    ) -> Option<ClassKey> {
        if !reads(&file.language) {
            return None;
        }
        match at {
            Some(f) => Some((f, class.to_string())),
            None => self.class_named(file, class),
        }
    }

    /// The in-tree class `name` means in `file`.
    pub(super) fn class_named(&self, file: &FileFacts, name: &str) -> Option<ClassKey> {
        let classes = self.classes();
        let settled = |k: ClassKey| {
            classes
                .at
                .get(&k)
                .is_some_and(|e| !e.ambiguous)
                .then_some(k)
        };
        let own = (file.file, name.to_string());
        if classes.at.contains_key(&own) {
            return settled(own);
        }
        match file.language.as_str() {
            "python" => self
                .py_named(file, name, |k| classes.at.contains_key(k))
                .and_then(settled),
            "javascript" | "typescript" => {
                let fm = self.file_mods(file);
                let (JsImportOf::Named(orig), target) = fm.js_binding(name)? else {
                    return None;
                };
                self.js_class(target, &orig, name, 0).and_then(settled)
            }
            "java" => {
                let files = classes.java.get(name)?;
                let package = |id: &FileId| {
                    self.by_file
                        .get(id)
                        .and_then(|f| f.packages.first())
                        .map(String::as_str)
                        .unwrap_or("")
                };
                let want = classes
                    .imported
                    .get(&(file.file, name.to_string()))
                    .or(file.packages.first())
                    .map(String::as_str)
                    .unwrap_or("");
                let top = |id: &&FileId| {
                    let qn = &classes.at[&(**id, name.to_string())].qn;
                    qn == name
                        || qn.strip_suffix(name).map(|q| q.trim_end_matches('.'))
                            == Some(want)
                };
                let mut found = files.iter().filter(|f| package(f) == want).filter(top);
                match (found.next(), found.next()) {
                    (Some(one), None) => settled((*one, name.to_string())),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Python: the one file, and the name there, an import of `file` binds
    /// `name` to: by name, or through `from m import *` of modules all the
    /// tree's. `declared`: whether a file declares the name.
    fn py_named(
        &self,
        file: &FileFacts,
        name: &str,
        declared: impl Fn(&(FileId, String)) -> bool,
    ) -> Option<(FileId, String)> {
        let fm = self.file_mods(file);
        let (files, orig) = match fm.py_binding(name) {
            Some(abs) => {
                let segs: Vec<String> = abs.split('.').map(str::to_string).collect();
                let (files, k) = self.modix().py_module_split(file.file, &segs)?;
                if k + 1 != segs.len() {
                    return None;
                }
                (files, segs[k].clone())
            }
            // Bound to something outside the tree, or never exported.
            None if name.starts_with('_')
                || self
                    .view(file.file)
                    .is_none_or(|v| v.ctx.binds.contains_key(name)) =>
            {
                return None;
            }
            None => (self.modix().py_star_files(file.file), name.to_string()),
        };
        let mut found = files
            .into_iter()
            .map(|f| (f, orig.clone()))
            .filter(|k| declared(k));
        let one = found.next()?;
        found.next().is_none().then_some(one)
    }

    /// The function `name` that `from m import *` takes from another file:
    /// see [`super::imported::CrossFile::star_function`].
    pub(super) fn star_named(
        &self,
        file: &FileFacts,
        name: &str,
    ) -> Option<(FileId, u32)> {
        let classes = self.classes();
        if classes
            .functions
            .contains_key(&(file.file, name.to_string()))
            || self.file_mods(file).py_binding(name).is_some()
        {
            return None;
        }
        let key = self.py_named(file, name, |k| classes.functions.contains_key(k))?;
        match classes.functions[&key].as_slice() {
            [one] => {
                let d = &self.by_file.get(&key.0)?.definitions[*one];
                Some((key.0, d.start_byte))
            }
            _ => None,
        }
    }

    /// The class a JS/TS module exports as `name` (`default` for a class
    /// the importer calls `local`).
    fn js_class(
        &self,
        file: FileId,
        name: &str,
        local: &str,
        depth: u32,
    ) -> Option<ClassKey> {
        if depth > 4 {
            return None;
        }
        let classes = self.classes();
        let own = (file, name.to_string());
        if classes.at.contains_key(&own) {
            return Some(own);
        }
        let hops = self.modix().js_export_hops(file, name);
        match hops.as_slice() {
            [JsExportHop::Local(l)] => {
                let own = (file, l.clone());
                classes.at.contains_key(&own).then_some(own)
            }
            [JsExportHop::From(orig, files)] => match files.as_slice() {
                [t] => self.js_class(*t, orig, local, depth + 1),
                _ => None,
            },
            // A default export the module index does not name: the class
            // of the file the importer calls it by.
            [] if name == "default" => {
                let own = (file, local.to_string());
                classes.at.contains_key(&own).then_some(own)
            }
            _ => None,
        }
    }

    /// What base `written` of a class of `file` is.
    fn base(&self, file: FileId, written: &str) -> Base {
        let Some(name) = base_name(written) else {
            return Base::Unknown;
        };
        let (Some(f), Some(view)) = (self.by_file.get(&file), self.view(file)) else {
            return Base::Unknown;
        };
        let lang = f.language.as_str();
        let head = name.split('.').next().unwrap_or(name);
        let last = simple(name);
        let bound = view.ctx.binds.get(head);
        if cgg_core::stdlib::is_methodless_base(lang, last)
            && bound.is_none_or(|b| b.class == Class::Stdlib)
        {
            return Base::Bare;
        }
        match bound {
            Some(b) if b.class != Class::Internal => {
                match view.rv.declared_value(&view.ctx, name) {
                    Some(Value::Lib(o)) => Base::Library(Box::new(o)),
                    _ => Base::Unknown,
                }
            }
            _ if name.contains('.') => Base::Unknown,
            _ => {
                if let Some(k) = self.class_named(f, name) {
                    return Base::Tree(k);
                }
                if bound.is_some() {
                    return Base::Unknown;
                }
                // Java: a type of a package imported whole, or of
                // `java.lang`, unless the tree declares one of its name.
                if let Some(Value::Lib(o)) = view.rv.declared_value(&view.ctx, name) {
                    return Base::Library(Box::new(o));
                }
                if lang == "java"
                    && !self.classes().java.contains_key(name)
                    && cgg_core::stdlib::java_package_declares("java.lang", name)
                        == Some(true)
                {
                    let library = stdlib_library_name(lang).to_string();
                    return Base::Library(Box::new(Origin {
                        kind: ExternalKind::Stdlib,
                        module: library.clone(),
                        library,
                        evidence: ExternalEvidence::InheritedMember,
                        path: vec![name.to_string()],
                    }));
                }
                Base::Unknown
            }
        }
    }

    /// The library classes `start` extends, through its in-tree bases:
    /// `None` when a base on the way is unknown, or when a class on the
    /// way (`start` included unless `bases_only`) declares `method` or
    /// answers for any.
    pub(super) fn outside_bases(
        &self,
        start: &ClassKey,
        method: Option<&str>,
        bases_only: bool,
    ) -> Option<Vec<Origin>> {
        let classes = self.classes();
        let mut out: Vec<Origin> = Vec::new();
        let mut seen: HashSet<ClassKey> = HashSet::new();
        let mut queue: VecDeque<ClassKey> = VecDeque::from([start.clone()]);
        while let Some(key) = queue.pop_front() {
            if !seen.insert(key.clone()) {
                continue;
            }
            let e = classes.at.get(&key)?;
            if e.ambiguous || seen.len() > MAX_CLASSES {
                return None;
            }
            if let Some(m) = method
                && (!(bases_only && key == *start) && classes.declares(&key, m)
                    // A class answering any attribute itself.
                    || e.methods.contains_key("__getattr__")
                    || e.methods.contains_key("__getattribute__"))
            {
                return None;
            }
            for b in &e.bases {
                match self.base(key.0, b) {
                    Base::Tree(k) => queue.push_back(k),
                    Base::Library(o) => out.push(*o),
                    Base::Bare => {}
                    Base::Unknown => return None,
                }
            }
        }
        Some(out)
    }

    /// Whether an in-tree class extending `start` declares `method`:
    /// `self.method()` may run it.
    fn overridden_below(&self, start: &ClassKey, method: &str) -> bool {
        let classes = self.classes();
        let lang = self
            .by_file
            .get(&start.0)
            .map(|f| family(&f.language).to_string())
            .unwrap_or_default();
        let mut seen: HashSet<&ClassKey> = HashSet::new();
        let mut names: Vec<&str> = vec![start.1.as_str()];
        while let Some(n) = names.pop() {
            for k in classes
                .derived
                .get(&(lang.clone(), n.to_string()))
                .into_iter()
                .flatten()
            {
                if seen.insert(k) {
                    if classes.declares(k, method) {
                        return true;
                    }
                    names.push(k.1.as_str());
                }
            }
        }
        false
    }

    /// The library class `method` of an object of `class` is inherited
    /// from.
    pub(super) fn inherited_from(
        &self,
        class: &ClassKey,
        method: &str,
        bases_only: bool,
    ) -> Option<Origin> {
        // `this.#m` is never inherited, and `Object`'s methods are the
        // language's.
        let lang = &self.by_file.get(&class.0)?.language;
        if method.starts_with('#')
            || cgg_core::stdlib::is_root_object_method(lang, method)
        {
            return None;
        }
        let key = (class.clone(), method.to_string(), bases_only);
        if let Some(known) = self.inherited.borrow().get(&key) {
            return known.clone();
        }
        let found = self.inherit(class, method, bases_only);
        self.inherited.borrow_mut().insert(key, found.clone());
        found
    }

    fn inherit(
        &self,
        class: &ClassKey,
        method: &str,
        bases_only: bool,
    ) -> Option<Origin> {
        let mut found = self
            .outside_bases(class, Some(method), bases_only)?
            .into_iter();
        let mut first = found.next()?;
        if found.any(|o| o.library != first.library || o.kind != first.kind)
            || (!bases_only && self.overridden_below(class, method))
        {
            return None;
        }
        first.evidence = ExternalEvidence::InheritedMember;
        Some(first)
    }

    /// Java: [`Self::inherited_from`] for a call written bare in `class`:
    /// a class around it could supply the method as well, so none may
    /// extend anything outside the tree.
    pub(super) fn inherited_in_scope(
        &self,
        file: &FileFacts,
        class: &str,
        method: &str,
    ) -> Option<Origin> {
        let classes = self.classes();
        let key = (file.file, class.to_string());
        let mut outer = classes.at.get(&key)?.outer.clone();
        while let Some(o) = outer {
            let k = (file.file, o);
            let Some(e) = classes.at.get(&k) else { break };
            if !self.outside_bases(&k, Some(method), false)?.is_empty() {
                return None;
            }
            outer = e.outer.clone();
        }
        self.inherited_from(&key, method, false)
    }

    /// The one method `name` of an object of `class`: see
    /// [`super::imported::CrossFile::method_at`]. `None` past a base that
    /// is not the tree's, which could declare it first.
    pub(super) fn declared_method(
        &self,
        class: ClassKey,
        name: &str,
    ) -> Option<(FileId, u32)> {
        let classes = self.classes();
        let mut seen: HashSet<ClassKey> = HashSet::new();
        let mut queue: VecDeque<ClassKey> = VecDeque::from([class]);
        while let Some(key) = queue.pop_front() {
            if !seen.insert(key.clone()) || seen.len() > MAX_CLASSES {
                continue;
            }
            let e = classes.at.get(&key).filter(|e| !e.ambiguous)?;
            if let Some(defs) = e.methods.get(name) {
                let f = self.by_file.get(&key.0)?;
                let [one] = defs.as_slice() else { return None };
                let d = &f.definitions[*one];
                return (!is_property(&f.language, d)).then_some((key.0, d.start_byte));
            }
            if classes.declares(&key, name) {
                return None;
            }
            for b in &e.bases {
                match self.base(key.0, b) {
                    Base::Tree(k) => queue.push_back(k),
                    Base::Bare => {}
                    Base::Library(_) | Base::Unknown => return None,
                }
            }
        }
        None
    }

    /// What `name` of an in-tree class holds: see
    /// [`super::imported::CrossFile::member`].
    pub(super) fn class_member(
        &self,
        class: ClassKey,
        name: &str,
        called: bool,
    ) -> Option<Value> {
        let classes = self.classes();
        let mut seen: HashSet<ClassKey> = HashSet::new();
        let mut queue: VecDeque<ClassKey> = VecDeque::from([class.clone()]);
        while let Some(key) = queue.pop_front() {
            if !seen.insert(key.clone()) || seen.len() > MAX_CLASSES {
                continue;
            }
            let e = classes.at.get(&key).filter(|e| !e.ambiguous)?;
            if let Some(ty) = e.results.get(name).filter(|_| called) {
                return self.returned(key.0, ty.as_deref()?, false, Some(&class));
            }
            // A TypeScript getter is read as the field it types.
            let typed_field = !called
                && classes
                    .assigned
                    .get(&key.0)
                    .is_some_and(|a| a.contains(name));
            if let Some(defs) = e.methods.get(name).filter(|_| !typed_field) {
                return self.result_of(key.0, defs, !called, Some(&class));
            }
            if classes
                .assigned
                .get(&key.0)
                .is_some_and(|a| a.contains(name))
            {
                if called {
                    return None;
                }
                let hop = (key.0, format!("{}.{name}", key.1));
                let v = self.hop(hop, || {
                    let view = self.view(key.0)?;
                    view.rv.field(&view.ctx, &key.1, name, self)
                });
                if let Some(v) = v {
                    return Some(self.placed(v, key.0, class.0));
                }
            }
            for b in &e.bases {
                if let Base::Tree(k) = self.base(key.0, b) {
                    queue.push_back(k);
                }
            }
        }
        None
    }

    /// A value read in file `at` for one in `from`: an in-tree type is
    /// named by its declaring file, a library value read in another file
    /// is an `imported-receiver`.
    fn placed(&self, v: Value, at: FileId, from: FileId) -> Value {
        match v {
            Value::Tree(t, None) => {
                match self.by_file.get(&at).and_then(|f| self.class_named(f, &t)) {
                    Some((f, t)) => Value::Tree(t, Some(f)),
                    None => Value::Tree(t, Some(at)),
                }
            }
            Value::Lib(mut o) if at != from => {
                o.evidence = ExternalEvidence::ImportedReceiver;
                Value::Lib(o)
            }
            v => v,
        }
    }

    /// The value every one of `defs` of `file` declares it returns;
    /// `read`: only for a property or getter, which is read, not called.
    fn result_of(
        &self,
        file: FileId,
        defs: &[usize],
        read: bool,
        of: Option<&ClassKey>,
    ) -> Option<Value> {
        let f = *self.by_file.get(&file)?;
        let mut ty: Option<&str> = None;
        let mut awaitable = false;
        for &i in defs {
            let d = &f.definitions[i];
            if is_property(&f.language, d) != read || !returns_as_declared(&f.language, d)
            {
                return None;
            }
            // TypeScript records the annotation apart from the signature.
            let t = match f.language.as_str() {
                "javascript" | "typescript" => d.declared_return.trim(),
                lang => {
                    awaitable |= lang == "python"
                        && d.signature_hint.trim_start().starts_with("async ");
                    crate::type_hints::written_return_type(lang, &d.signature_hint)?
                }
            };
            if t.is_empty() {
                return None;
            }
            if *ty.get_or_insert(t) != t {
                return None;
            }
        }
        self.returned(file, ty?, awaitable, of)
    }

    /// The value a callable of `file` declared to return `ty` hands back;
    /// `of`: the class it was called on, which `Self` and `this` name.
    fn returned(
        &self,
        file: FileId,
        ty: &str,
        awaitable: bool,
        of: Option<&ClassKey>,
    ) -> Option<Value> {
        let promised = ["Promise<", "PromiseLike<"]
            .iter()
            .find_map(|p| ty.strip_prefix(p)?.strip_suffix('>'));
        let awaitable = awaitable || promised.is_some();
        let ty = promised.unwrap_or(ty).trim();
        let view = self.view(file)?;
        let own = matches!(ty.trim_matches('"'), "Self" | "this" | "typing.Self");
        let v = match of {
            Some((f, c)) if own => Value::Tree(c.clone(), Some(*f)),
            _ => view.rv.declared_value(&view.ctx, ty)?,
        };
        let v = match v {
            Value::Tree(..) => self.placed(v, file, file),
            v => v,
        };
        Some(if awaitable {
            Value::Awaitable(Box::new(v))
        } else {
            v
        })
    }

    /// What the module-level function `name` means in `file` declares it
    /// returns.
    pub(super) fn function_value(&self, file: &FileFacts, name: &str) -> Option<Value> {
        let named = |f: FileId, name: &str| -> Option<Value> {
            let defs = self.classes().functions.get(&(f, name.to_string()))?;
            // A redefinition or a second binding of the name.
            if defs.len() != 1 {
                return None;
            }
            self.result_of(f, defs, false, None)
        };
        if self
            .classes()
            .functions
            .contains_key(&(file.file, name.to_string()))
        {
            return named(file.file, name);
        }
        match file.language.as_str() {
            "python" => {
                let (f, orig) = self
                    .py_named(file, name, |k| self.classes().functions.contains_key(k))?;
                named(f, &orig)
            }
            "javascript" | "typescript" => {
                let fm = self.file_mods(file);
                let (JsImportOf::Named(orig), target) = fm.js_binding(name)? else {
                    return None;
                };
                named(target, &orig)
            }
            _ => None,
        }
    }
}

/// A property or getter: reading it runs it.
fn is_property(lang: &str, d: &DefRecord) -> bool {
    match lang {
        "python" => d.attributes.iter().any(|a| {
            let a = a.trim_start_matches('@');
            a.split('(').next().unwrap_or(a).ends_with("property")
        }),
        "javascript" | "typescript" => {
            d.signature_hint
                .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .filter(|w| !w.is_empty())
                .take_while(|w| *w != d.simple_name)
                .last()
                == Some("get")
        }
        _ => false,
    }
}

/// Whether calling `d` hands back what its signature declares: a Python
/// decorator may replace the function (`@contextmanager`, `@fixture`).
fn returns_as_declared(lang: &str, d: &DefRecord) -> bool {
    lang != "python"
        || d.attributes.iter().all(|a| {
            let a = a.trim_start_matches('@');
            let a = a.split('(').next().unwrap_or(a);
            a.contains(':')
                || matches!(
                    a.rsplit('.').next().unwrap_or(a),
                    "staticmethod"
                        | "classmethod"
                        | "abstractmethod"
                        | "override"
                        | "cache"
                        | "lru_cache"
                        | "property"
                        | "cached_property"
                )
        })
}
