//! Swift modules: which build target each file belongs to, what a file sees
//! of the others, and what its types are.
//!
//! A Swift name is in scope in every file of its module, with no import; an
//! imported module lends its `public` names (`@testable`, its internal ones
//! too). SwiftPM targets are modules, declared in `Package.swift` or, where
//! the manifest computes them, read off the directories SwiftPM looks in
//! (`Sources/Core/…` is `Core`). A file no package claims (an Xcode
//! project's) is of an unknown module: what it sees by name is a guess.

use cgg_core::graph::CallableKind;
use cgg_core::ids::{CallableId, FileId};
use cgg_core::{FileFacts, Graph};
use cgg_lang::plugins::swift::{
    IMPORT_ATTR_KIND, TARGET_KIND, TYPE_KIND, VALUE_CALL_KIND,
};
use std::collections::{HashMap, HashSet};

/// Where SwiftPM looks for a target of no `path:`, in order.
const TARGET_DIRS: &[&str] = &["Sources", "Source", "src", "srcs", "Tests", "Plugins"];

/// Protocols and raw types that give a type no member a bare call could be
/// of, bar those in [`INERT_MEMBERS`].
const INERT_BASES: &[&str] = &[
    "CaseIterable",
    "Codable",
    "CustomDebugStringConvertible",
    "CustomStringConvertible",
    "Decodable",
    "Encodable",
    "Equatable",
    "Error",
    "Hashable",
    "Identifiable",
    "Int",
    "RawRepresentable",
    "Sendable",
    "String",
];
const INERT_MEMBERS: &[&str] = &["encode", "hash"];

fn is_swift(f: &&FileFacts) -> bool {
    f.language == "swift"
}

fn last(path: &str) -> &str {
    path.rsplit('.').next().unwrap_or(path)
}

/// `my-lib` is imported as `my_lib`.
fn module_name(target: &str) -> String {
    target
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect()
}

fn view_refs<'f>(
    f: &'f FileFacts,
    kind: &'static str,
) -> impl Iterator<Item = &'f cgg_core::ViewRef> {
    f.view_refs.iter().filter(move |v| v.kind == kind)
}

/// Drops the qualifier of each base the tree declares (`Core.Widget`,
/// `Outer.Inner`). One left qualified names a type of a module outside the
/// tree, whatever class of the name the tree has: the lookups of bases read
/// a dotted Swift base so.
pub fn settle_bases(facts: &mut [FileFacts]) {
    let dotted = |f: &FileFacts| {
        view_refs(f, cgg_lang::plugins::CLASS_BASES_KIND).any(|v| v.detail.contains('.'))
    };
    let files: Vec<usize> = (0..facts.len())
        .filter(|&i| facts[i].language == "swift" && dotted(&facts[i]))
        .collect();
    if files.is_empty() {
        return;
    }
    let mut own: HashSet<String> = HashSet::new();
    let mut declared: HashSet<String> = HashSet::new();
    for f in facts.iter().filter(is_swift) {
        for v in view_refs(f, TYPE_KIND) {
            if v.detail != "extension" {
                declared.insert(last(&v.name).to_string());
            }
            own.extend(v.name.split('.').map(str::to_string));
        }
        own.extend(f.type_aliases.iter().map(|a| last(&a.name).to_string()));
        own.extend(view_refs(f, TARGET_KIND).map(|v| module_name(&v.name)));
        let path = f.path_in_tree();
        let mut dirs = path.split('/').rev();
        dirs.next();
        own.extend(dirs.map(module_name));
    }
    for i in files {
        let f = &mut facts[i];
        let imported: HashSet<String> = f
            .imports
            .iter()
            .filter_map(|i| i.path.split('.').next())
            .map(|m| m.trim().to_string())
            .collect();
        // A module the file does not import is the project's own, by a name
        // the tree does not show; a type the tree only extends is the one
        // its extensions name.
        let outside = |b: &str| {
            b.split_once('.').is_some_and(|(head, _)| {
                !own.contains(head)
                    && imported.contains(head)
                    && declared.contains(last(b))
            })
        };
        let read = |b: &str| {
            if outside(b) {
                b.to_string()
            } else {
                last(b).to_string()
            }
        };
        for d in &mut f.definitions {
            for b in d.base_types.iter_mut().filter(|b| b.contains('.')) {
                *b = read(b);
            }
        }
        for v in &mut f.view_refs {
            if v.kind == cgg_lang::plugins::CLASS_BASES_KIND && v.detail.contains('.') {
                v.detail = v.detail.lines().map(read).collect::<Vec<_>>().join("\n");
            }
        }
    }
}

/// Settles each `done?(x)` as a call of no function of the tree
/// ([`FileFacts::ns_calls`]). One of a local holding a method (`let done =
/// o?.run`) was rewritten to that method's call before, and stays it.
pub fn settle_value_calls(f: &mut FileFacts) {
    if f.language != "swift" {
        return;
    }
    let values: HashSet<(u32, &str)> = view_refs(f, VALUE_CALL_KIND)
        .map(|v| (v.site_byte, v.name.as_str()))
        .collect();
    if values.is_empty() {
        return;
    }
    let mut settled = Vec::new();
    for (i, r) in f.references.iter().enumerate() {
        if !r.dot_call
            && matches!(r.receiver_hint.as_str(), "" | "self")
            && values.contains(&(r.site_byte, r.name.as_str()))
        {
            settled.push((i, cgg_core::NsCall::new(r.name.clone(), Vec::new())));
        }
    }
    f.ns_calls.extend(settled);
}

/// Whether the base `written`, read by [`settle_bases`], is a type outside
/// the tree.
pub(crate) fn outside_base(language: &str, written: &str) -> bool {
    language == "swift" && written.contains('.')
}

/// The Swift types all of whose members the tree shows, by last segment: a
/// call through a value of one reaches its own members and no other type's.
/// The bases of each are such types or [`INERT_BASES`]. With the standard
/// types the tree declares none of the name of.
pub fn settled_types(facts: &[FileFacts]) -> HashSet<String> {
    let mut bases: HashMap<&str, Vec<&str>> = HashMap::new();
    for f in facts.iter().filter(is_swift) {
        for v in view_refs(f, TYPE_KIND).filter(|v| v.detail != "extension") {
            bases.entry(last(&v.name)).or_default();
        }
    }
    for f in facts.iter().filter(is_swift) {
        for a in &f.type_aliases {
            bases.remove(last(&a.name));
        }
        for v in view_refs(f, cgg_lang::plugins::CLASS_BASES_KIND) {
            if let Some(of) = bases.get_mut(last(&v.name)) {
                of.extend(v.detail.lines());
            }
        }
    }
    let std = cgg_core::stdlib::SWIFT_STD_TYPES
        .iter()
        .filter(|ty| !bases.contains_key(*ty))
        .map(|ty| ty.to_string())
        .collect::<Vec<_>>();
    // What each open type opens, from the bases the tree does not show.
    let mut derived: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut open: Vec<&str> = Vec::new();
    for (ty, of) in &bases {
        for b in of {
            if bases.contains_key(b) {
                derived.entry(b).or_default().push(ty);
            } else if !INERT_BASES.contains(b) {
                open.push(ty);
            }
        }
    }
    while let Some(ty) = open.pop() {
        if bases.remove(ty).is_some() {
            open.extend(derived.get(ty).into_iter().flatten());
        }
    }
    bases.into_keys().map(str::to_string).chain(std).collect()
}

/// The files that only extend a type, with its path, where one file of the
/// tree declares it: they hold parts of that type, not another of its name.
pub(crate) fn extension_files(facts: &[FileFacts]) -> HashSet<(FileId, &str)> {
    let mut declared: HashMap<&str, HashSet<FileId>> = HashMap::new();
    let mut extended: HashSet<(FileId, &str)> = HashSet::new();
    for f in facts.iter().filter(is_swift) {
        for v in view_refs(f, TYPE_KIND) {
            if v.detail == "extension" {
                extended.insert((f.file, v.name.as_str()));
            } else {
                declared.entry(&v.name).or_default().insert(f.file);
            }
        }
    }
    extended.retain(|(file, name)| {
        declared
            .get(name)
            .is_some_and(|of| of.len() == 1 && !of.contains(file))
    });
    extended
}

/// What the innermost type around `caller` declaring a `typealias` of `name`
/// says it is.
pub(crate) fn alias_around<'a>(
    aliases: &'a HashMap<String, String>,
    name: &str,
    caller: &str,
) -> Option<&'a String> {
    let mut scope = caller;
    while let Some((outer, _)) = scope.rsplit_once('.') {
        if let Some(ty) = aliases.get(&format!("{outer}.{name}")) {
            return Some(ty);
        }
        scope = outer;
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    File,
    Module,
    Public,
}

/// The access a declaration is written with.
fn access(signature: &str) -> Access {
    let head = signature.split(" func ").next().unwrap_or("");
    for word in head.split_whitespace() {
        match word {
            "private" | "fileprivate" => return Access::File,
            "public" | "open" | "package" => return Access::Public,
            _ => {}
        }
    }
    Access::Module
}

struct Function {
    id: CallableId,
    file: FileId,
    access: Access,
}

/// The functions a bare name can mean in a file.
pub(crate) struct Visible {
    pub(crate) ids: Vec<CallableId>,
    /// They are the calling file's module's, or one it imports declares
    /// them: the name means them unless something nearer has it.
    pub(crate) settled: bool,
}

/// See the module docs.
#[derive(Default)]
pub(crate) struct SwiftModules {
    /// The target of each file one claims: `(package, name)` by index.
    module_of: HashMap<FileId, usize>,
    /// Module name → its targets.
    named: HashMap<String, Vec<usize>>,
    /// The modules each file imports, and whether `@testable`.
    imports: HashMap<FileId, Vec<(String, bool)>>,
    /// Target → the modules it hands on (`@_exported import`).
    exports: HashMap<usize, Vec<String>>,
    /// Top-level functions by name.
    functions: HashMap<String, Vec<Function>>,
    /// Types the tree declares, by last segment (an `extension` declares
    /// none), and whether each declaration is a protocol.
    types: HashMap<String, bool>,
    /// `typealias G = F`: `G`, by its full path, to what it names.
    aliases: HashMap<String, String>,
    /// The methods of each `extension [Item]` and `extension [Key: Item]`, by
    /// `Array` or `Dictionary` and name.
    sugared: HashMap<(&'static str, String), Vec<CallableId>>,
    /// The names of methods, and the files the parser gave up on, where a
    /// method may read as a function.
    methods: HashSet<String>,
    misread: HashSet<FileId>,
}

impl SwiftModules {
    pub(crate) fn build(graph: &Graph, facts: &[FileFacts]) -> Self {
        let mut out = SwiftModules::default();
        if !facts.iter().any(|f| f.language == "swift") {
            return out;
        }
        out.place_files(facts);
        out.aliases = crate::type_hints::swift_type_alias_index(facts);
        let mut by_start: HashMap<(FileId, u32), CallableId> = HashMap::new();
        for n in graph.callables.values() {
            if n.language != "swift" || n.synthetic {
                continue;
            }
            if n.kind == CallableKind::Function {
                by_start.insert((n.file, n.start_byte), n.id);
            }
            if n.qualified_name.starts_with('[')
                && let Some(owner) = n.qualified_name.strip_suffix(&n.simple_name)
                && let Some(ty) =
                    crate::type_hints::swift_literal_type(owner.trim_end_matches('.'))
            {
                out.sugared
                    .entry((ty, n.simple_name.clone()))
                    .or_default()
                    .push(n.id);
            }
        }
        for f in facts.iter().filter(is_swift) {
            if f.parse_errors {
                out.misread.insert(f.file);
            }
            for d in &f.definitions {
                if d.qualified_name != d.simple_name && !d.is_nested_fn() {
                    out.methods.insert(d.simple_name.clone());
                }
                if d.qualified_name != d.simple_name || d.is_nested_fn() {
                    continue;
                }
                let Some(&id) = by_start.get(&(f.file, d.start_byte)) else {
                    continue;
                };
                out.functions
                    .entry(d.simple_name.clone())
                    .or_default()
                    .push(Function {
                        id,
                        file: f.file,
                        access: access(&d.signature_hint),
                    });
            }
            for v in view_refs(f, TYPE_KIND).filter(|v| v.detail != "extension") {
                *out.types.entry(last(&v.name).to_string()).or_default() |=
                    v.detail == "protocol";
            }
            let flagged = |module: &str, flag: &str| {
                view_refs(f, IMPORT_ATTR_KIND)
                    .any(|v| v.detail == flag && v.name.split('.').next() == Some(module))
            };
            let mut list: Vec<(String, bool)> = Vec::new();
            for i in f.imports.iter().filter(|i| i.kind == "import") {
                let module = i.path.split('.').next().unwrap_or("").trim();
                if module.is_empty() || !out.named.contains_key(module) {
                    continue;
                }
                list.push((module.to_string(), flagged(module, "testable")));
                if flagged(module, "_exported")
                    && let Some(own) = out.module_of.get(&f.file)
                {
                    out.exports
                        .entry(*own)
                        .or_default()
                        .push(module.to_string());
                }
            }
            if !list.is_empty() {
                out.imports.insert(f.file, list);
            }
        }
        out
    }

    /// The target of each file, from the manifests' `path:`s and SwiftPM's
    /// own directories.
    fn place_files(&mut self, facts: &[FileFacts]) {
        struct Package {
            /// With its trailing `/`; empty at the root.
            root: String,
            /// `(module, path below the root with its `/`)`.
            pathed: Vec<(String, String)>,
            /// Modules named with no `path:`, and whether of tests.
            plain: Vec<(String, bool)>,
        }
        let mut packages: Vec<Package> = Vec::new();
        for f in facts.iter().filter(is_swift) {
            let path = f.path_in_tree();
            let Some(root) = path.strip_suffix("Package.swift") else {
                continue;
            };
            if !(root.is_empty() || root.ends_with('/')) {
                continue;
            }
            // A source file of the name (`Models/Package.swift`) is none.
            if !f.imports.iter().any(|i| i.path == "PackageDescription") {
                continue;
            }
            let mut p = Package {
                root: root.to_string(),
                pathed: Vec::new(),
                plain: Vec::new(),
            };
            for v in view_refs(f, TARGET_KIND) {
                let Some((_, dir)) = v.detail.split_once('\n') else {
                    let test = v.detail == "testTarget";
                    p.plain.push((module_name(&v.name), test));
                    continue;
                };
                let dir = dir.trim_start_matches("./").trim_end_matches('/');
                if matches!(dir, "" | ".") {
                    p.pathed.push((module_name(&v.name), String::new()));
                } else {
                    p.pathed.push((module_name(&v.name), format!("{dir}/")));
                }
            }
            packages.push(p);
        }
        // The deepest package and the longest path win.
        packages.sort_by(|a, b| {
            b.root
                .len()
                .cmp(&a.root.len())
                .then_with(|| a.root.cmp(&b.root))
        });
        for p in &mut packages {
            p.pathed
                .sort_by_key(|(_, dir)| std::cmp::Reverse(dir.len()));
        }
        let mut index: HashMap<(usize, String), usize> = HashMap::new();
        for f in facts.iter().filter(is_swift) {
            let path = f.path_in_tree();
            let Some((k, p, below)) = packages
                .iter()
                .enumerate()
                .find_map(|(k, p)| Some((k, p, path.strip_prefix(p.root.as_str())?)))
            else {
                continue;
            };
            if below == "Package.swift" {
                continue;
            }
            let given = p
                .pathed
                .iter()
                .find(|(_, dir)| below.starts_with(dir.as_str()))
                .map(|(m, _)| m.clone());
            let module = given.or_else(|| {
                let (top, rest) = below.split_once('/')?;
                if !TARGET_DIRS.contains(&top) {
                    return None;
                }
                let dir = rest.split_once('/').map(|(dir, _)| module_name(dir));
                let declared = |m: &String| p.plain.iter().any(|(t, _)| t == m);
                if let Some(m) = dir.filter(|m| {
                    // The manifest computes its targets' names.
                    declared(m) || p.plain.is_empty() && p.pathed.is_empty()
                }) {
                    return Some(m);
                }
                // A lone target may take the whole directory for itself.
                let mut of_kind =
                    p.plain.iter().filter(|(_, test)| *test == (top == "Tests"));
                match (of_kind.next(), of_kind.next()) {
                    (Some((one, _)), None) => Some(one.clone()),
                    _ => None,
                }
            });
            let Some(module) = module else { continue };
            let next = index.len();
            let id = *index.entry((k, module.clone())).or_insert(next);
            if id == next {
                self.named.entry(module).or_default().push(id);
            }
            self.module_of.insert(f.file, id);
        }
    }

    /// The type that `name`, written in `caller`, is a `typealias` of: the
    /// innermost alias of the name around it.
    pub(crate) fn aliased(&self, name: &str, caller: Option<&str>) -> Option<&str> {
        if self.aliases.is_empty() || self.types.contains_key(name) {
            return None;
        }
        caller
            .and_then(|c| alias_around(&self.aliases, name, c))
            .or_else(|| self.aliases.get(name))
            .map(|ty| last(ty))
    }

    /// The methods `name` the tree gives some arrays or dictionaries.
    pub(crate) fn sugared(&self, ty: &str, name: &str) -> &[CallableId] {
        let ty = match ty {
            "Array" => "Array",
            "Dictionary" => "Dictionary",
            _ => return &[],
        };
        let of = self.sugared.get(&(ty, name.to_string()));
        of.map_or(&[], Vec::as_slice)
    }

    /// Whether the tree declares, not only extends, a type `name`.
    pub(crate) fn declares(&self, name: &str) -> bool {
        self.types.contains_key(name)
    }

    /// The standard protocols of the standard type `ty`, unless the tree
    /// declares a type of the name.
    pub(crate) fn std_conformances(&self, ty: &str) -> Option<&'static [&'static str]> {
        if self.types.contains_key(ty) {
            return None;
        }
        cgg_core::stdlib::swift_conformances(ty)
    }

    /// The classes a class of Apple's frameworks derives from, unless the
    /// tree declares a type of the name.
    pub(crate) fn std_superclasses(&self, ty: &str) -> Vec<&'static str> {
        let above = |ty: &&'static str| cgg_core::stdlib::swift_superclass(ty);
        let first = cgg_core::stdlib::swift_superclass(ty);
        std::iter::successors(first.filter(|_| !self.types.contains_key(ty)), above)
            .collect()
    }

    /// The members among `ids` that a call in `file` can name: not another
    /// file's `private` one, nor one of a same-named type of another
    /// target. With whether they are known to be of one type.
    pub(crate) fn own_members(
        &self,
        graph: &Graph,
        file: FileId,
        ids: &[CallableId],
    ) -> (Vec<CallableId>, bool) {
        let own = self.module_of.get(&file);
        let nodes: Vec<_> = ids
            .iter()
            .filter_map(|c| graph.callables.get(c))
            .filter(|n| n.file == file || access(&n.signature_hint) != Access::File)
            .collect();
        // An extension of an imported type: its members are in both.
        let near: Vec<CallableId> = nodes
            .iter()
            .filter(|n| own.is_some() && self.module_of.get(&n.file) == own)
            .map(|n| n.id)
            .collect();
        if near.is_empty() {
            (nodes.iter().map(|n| n.id).collect(), false)
        } else {
            (near, true)
        }
    }

    /// The targets `file` imports, with what they hand on.
    fn imported(&self, file: FileId) -> Vec<(usize, bool)> {
        let mut out: Vec<(usize, bool)> = Vec::new();
        let mut open: Vec<(&str, bool)> = self
            .imports
            .get(&file)
            .into_iter()
            .flatten()
            .map(|(m, t)| (m.as_str(), *t))
            .collect();
        while let Some((name, testable)) = open.pop() {
            for &m in self.named.get(name).into_iter().flatten() {
                if out.iter().any(|(o, t)| *o == m && (*t || !testable)) {
                    continue;
                }
                out.push((m, testable));
                open.extend(
                    self.exports
                        .get(&m)
                        .into_iter()
                        .flatten()
                        .map(|e| (e.as_str(), false)),
                );
            }
        }
        out
    }

    /// What the bare call `name(…)` in `file` can mean of the tree's
    /// top-level functions; `None` where no top-level function has the name.
    /// `fits` says whether any of some functions can take the call.
    pub(crate) fn visible(
        &self,
        file: FileId,
        name: &str,
        fits: impl Fn(&[CallableId]) -> bool,
    ) -> Option<Visible> {
        let all = self.functions.get(name)?;
        let ids = |keep: &dyn Fn(&Function) -> bool| -> Vec<CallableId> {
            all.iter().filter(|f| keep(f)).map(|f| f.id).collect()
        };
        let own_module = self.module_of.get(&file);
        let near = |f: &Function| f.file == file || f.access != Access::File;
        // The module's own functions hide an imported one the call fits as
        // well.
        if let Some(own) = own_module {
            let own = ids(&|f| near(f) && self.module_of.get(&f.file) == Some(own));
            if !own.is_empty() && fits(&own) {
                return Some(Visible {
                    ids: own,
                    settled: true,
                });
            }
        }
        let imported = self.imported(file);
        let lent = |f: &Function| {
            let m = self.module_of.get(&f.file);
            imported.iter().any(|(i, testable)| {
                Some(i) == m
                    && (f.access == Access::Public
                        || *testable && f.access == Access::Module)
            })
        };
        let lent = ids(&lent);
        if !lent.is_empty() {
            let from: HashSet<usize> = all
                .iter()
                .filter(|f| lent.contains(&f.id))
                .filter_map(|f| self.module_of.get(&f.file).copied())
                .collect();
            return Some(Visible {
                settled: own_module.is_some() && from.len() == 1,
                ids: lent,
            });
        }
        // One side's module is not known.
        Some(Visible {
            ids: ids(&|f| {
                near(f)
                    && (f.file == file
                        || !self.module_of.contains_key(&f.file)
                        || self.module_of.get(&f.file) == own_module)
            }),
            settled: false,
        })
    }

    /// Whether the bare call `name(…)` in the function `caller` can mean
    /// nothing of the tree: only methods have the name, and code outside
    /// every type names no member.
    pub(crate) fn names_only_members(
        &self,
        file: FileId,
        caller: &str,
        name: &str,
    ) -> bool {
        !caller.contains('.')
            && !self.misread.contains(&file)
            && self.methods.contains(name)
            && !self.functions.contains_key(name)
            && !self.types.contains_key(name)
    }

    /// Whether every type `owner` inherits from is known to lend no member
    /// `name`: declared in the tree (whose members were looked up first) or
    /// one of [`INERT_BASES`].
    pub(crate) fn closed<'b>(
        &self,
        owner: &str,
        name: &str,
        bases: impl Fn(&str) -> &'b [String],
    ) -> bool {
        if INERT_MEMBERS.contains(&name) {
            return false;
        }
        let mut seen: HashSet<String> = HashSet::new();
        let mut open = vec![owner.to_string()];
        while let Some(t) = open.pop() {
            if !seen.insert(t.clone()) {
                continue;
            }
            if self.types.contains_key(&t) {
                open.extend(bases(&t).iter().cloned());
            } else if t == owner || !INERT_BASES.contains(&t.as_str()) {
                return false;
            }
        }
        true
    }
}
