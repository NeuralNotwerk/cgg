//! Library scope for languages whose imports name files (WS14).
//!
//! Dart: a file sees its own library's top-level names (itself and its
//! `part` files), and the names each `import` brings in — the imported
//! library's top-level declarations and everything it `export`s, filtered
//! by `show` / `hide` — unless the import has a prefix (`as p`), when they
//! are reached only as `p.name`. `package:<name>/x.dart` is
//! `<root>/lib/x.dart` of the `pubspec.yaml` declaring `<name>`; a package
//! no pubspec in the tree declares, and `dart:` libraries, are
//! dependencies.
//!
//! A call this scope decides is bound only to what the scope holds, or
//! refused (recorded): never matched by name against the rest of the tree,
//! which bound `expect()` from `package:test` to whichever workspace file
//! declared an `expect`. Every lookup is keyed by file and name; nothing
//! here is built from a list of names.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use cgg_core::{
    FileFacts, ImportRecord, RefRecord,
    graph::Graph,
    ids::{CallableId, FileId},
};

use crate::modules::{Scoped, normalize};

/// Export chains deeper than this are not followed.
const MAX_DEPTH: u8 = 16;

/// Where a Dart URI leads from a given file.
#[derive(Debug, Clone, PartialEq)]
enum Target {
    /// An analyzed file of the tree.
    File(FileId),
    /// A library outside the tree (`dart:async`, a package no pubspec of
    /// the tree declares).
    External(String),
    /// A path into the tree that names no analyzed file (generated code,
    /// a file in a language filter's shadow): nothing can be judged.
    Unknown,
}

/// One `import` / `export` directive.
#[derive(Debug, Clone, Default)]
struct Directive {
    uri: String,
    prefix: String,
    show: Option<HashSet<String>>,
    hide: HashSet<String>,
    /// Where `uri` leads, resolved once when the index is built.
    target: Option<Target>,
}

impl Directive {
    fn allows(&self, name: &str) -> bool {
        self.show.as_ref().is_none_or(|s| s.contains(name)) && !self.hide.contains(name)
    }
}

#[derive(Debug, Default)]
struct DartFile {
    imports: Vec<Directive>,
    exports: Vec<Directive>,
    parts: Vec<String>,
    part_of: Option<String>,
    part_of_library: Option<String>,
    /// The library the file belongs to, and that library's files (it and
    /// its parts), resolved once when the index is built.
    library: Option<FileId>,
    library_files: Vec<FileId>,
    /// Whether a part it names is not in the tree.
    missing_part: bool,
    /// [`LibIndex::dart_outside_type`] of each name asked: a file writes the
    /// same few types over and over.
    outside: Mutex<HashMap<String, Option<String>>>,
}

/// The type a Scala extension adds its members to.
#[derive(Debug, Clone)]
enum ExtensionOf {
    /// An unbounded type parameter's, `Any`'s.
    Any,
    Type(String),
    /// Not a plain type name (`A with B`, a function type).
    Unread,
}

#[derive(Debug)]
struct ScalaExtension {
    id: CallableId,
    file: FileId,
    of: ExtensionOf,
    /// By an `implicit def`: the class it makes may declare what the
    /// converted type has itself.
    converted: bool,
}

impl ScalaExtension {
    fn new(c: &cgg_core::graph::CallableNode, of: ExtensionOf) -> Self {
        Self {
            id: c.id,
            file: c.file,
            of,
            converted: false,
        }
    }
}

/// What a Scala receiver's type says of the extensions declaring the
/// called name. One in neither list is not settled.
#[derive(Default)]
pub(crate) struct ScalaReceiver {
    pub taken: Vec<CallableId>,
    /// Extensions for a type the receiver's is no kind of.
    pub refused: Vec<CallableId>,
}

/// `Foo` of `a.b.Foo[Int]`.
fn scala_type_name(ty: &str) -> &str {
    let ty = ty.split(['[', '(']).next().unwrap_or(ty).trim();
    ty.rsplit('.').next().unwrap_or(ty)
}

/// A final type of the standard library: no other type derives from it.
pub(crate) fn scala_final(ty: &str) -> bool {
    scala_number(ty) || matches!(ty, "String" | "Boolean" | "Unit" | "Symbol" | "Array")
}

fn scala_number(ty: &str) -> bool {
    scala_width(ty).is_some()
}

/// Where a number type stands among those a value of it is widened to:
/// `Byte`, `Short`, `Int`, `Long`, `Float`, `Double`.
fn scala_width(ty: &str) -> Option<u8> {
    ["Byte", "Short", "Int", "Long", "Float", "Double"]
        .iter()
        .zip(0..)
        .find_map(|(t, n)| (*t == ty).then_some(n))
        // A `Char` is widened as a `Short` is, though not from a `Byte`.
        .or_else(|| (ty == "Char").then_some(1))
}

/// Whether a value of the number type `from` is widened to a `to`.
fn scala_widens(from: &str, to: &str) -> bool {
    to != "Char"
        && scala_width(from)
            .zip(scala_width(to))
            .is_some_and(|(a, b)| a < b)
}

/// The type an extension's header (`[T <: Foo](private val x: T)(…)`, from
/// the type parameters on) takes.
fn extension_of(header: &str) -> ExtensionOf {
    let group = |s: &str, open: char, close: char| -> Option<usize> {
        let mut depth = 0i32;
        s.char_indices()
            .filter(|&(i, c)| !(c == '>' && s[..i].ends_with(['=', '-'])))
            .find_map(|(i, c)| {
                depth += (c == open) as i32 - (c == close) as i32;
                (depth == 0).then_some(i)
            })
    };
    let mut rest = header.trim();
    let mut params = "";
    if rest.starts_with('[')
        && let Some(end) = group(rest, '[', ']')
    {
        (params, rest) = (&rest[1..end], &rest[end + 1..]);
    }
    let value = loop {
        let Some(open) = rest.find('(') else {
            return ExtensionOf::Unread;
        };
        rest = &rest[open..];
        let Some(end) = group(rest, '(', ')') else {
            return ExtensionOf::Unread;
        };
        let inner = rest[1..end].trim();
        if !inner.starts_with("using ") {
            break inner;
        }
        rest = &rest[end + 1..];
    };
    let Some((_, ty)) = value.split_once(':') else {
        return ExtensionOf::Unread;
    };
    let ty = ty.trim().trim_start_matches("=>").trim();
    let plain = |ty: &str| {
        let head = ty.split('[').next().unwrap_or(ty).trim();
        let end = ty.find('[').map_or(ty.len(), |at| {
            group(&ty[at..], '[', ']').map_or(0, |e| at + e + 1)
        });
        (end == ty.len()
            && !head.is_empty()
            && head
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.')))
        .then(|| head.to_string())
    };
    let Some(head) = plain(ty) else {
        return ExtensionOf::Unread;
    };
    if matches!(head.as_str(), "Any" | "AnyRef" | "AnyVal" | "Object") {
        return ExtensionOf::Any;
    }
    // `T`, `T <: Foo`, `T : Numeric` of the type parameters.
    let mut depth = 0i32;
    let own = params
        .split(|c: char| {
            depth += (c == '[') as i32 - (c == ']') as i32;
            c == ',' && depth == 0
        })
        .map(|p| p.trim().trim_start_matches(['+', '-']))
        .find(|p| {
            p.strip_prefix(head.as_str()).is_some_and(|r| {
                !r.starts_with(|c: char| c.is_alphanumeric() || c == '_')
            })
        });
    match own.map(|p| p[head.len()..].trim()) {
        None => ExtensionOf::Type(head),
        Some("") => ExtensionOf::Any,
        Some(bound) => bound
            .strip_prefix("<:")
            .and_then(|b| plain(b.trim()))
            .map_or(ExtensionOf::Unread, ExtensionOf::Type),
    }
}

/// A Scala type declaration (WS14b).
#[derive(Debug)]
struct ScalaType<'a> {
    file: FileId,
    /// Path within its package (`Outer.Inner`); empty for `new T { … }`.
    path: &'a str,
    package: &'a str,
    kind: &'a str,
    bases: &'a [String],
    /// The types a self-type annotation names (`this: Logging =>`):
    /// their members are the body's own, as a base's are.
    self_types: &'a [String],
    span: (u32, u32),
}

/// One Scala file's imports.
#[derive(Debug, Default, Clone)]
struct ScalaImports {
    /// Name in scope → the path it imports (`Z` → `a.b.Y` for
    /// `import a.b.{Y => Z}`).
    exact: HashMap<String, String>,
    /// `import a.b._` / `a.b.*` prefixes.
    wild: Vec<String>,
    /// Imports written in a block or a class body, by the span they are
    /// in scope in (`ImportRecord::scope`); not in `exact` or `wild`.
    scoped: Vec<((u32, u32), ImportRecord)>,
}

impl ScalaImports {
    /// The imports in scope at byte `site`: the file's, plus those of
    /// the blocks and bodies around it.
    fn at(&self, site: u32) -> std::borrow::Cow<'_, ScalaImports> {
        let mut around = self
            .scoped
            .iter()
            .filter(|((s, e), _)| *s <= site && site < *e)
            .peekable();
        if around.peek().is_none() {
            return std::borrow::Cow::Borrowed(self);
        }
        let mut im = ScalaImports {
            exact: self.exact.clone(),
            wild: self.wild.clone(),
            scoped: Vec::new(),
        };
        for (_, imp) in around {
            scala_import(imp, &mut im);
        }
        std::borrow::Cow::Owned(im)
    }
}

/// An Elixir alias's module (or a PHP `use`'s name) with the span it is
/// scoped to (`None`: the file).
type ScopedAlias = (Option<(u32, u32)>, String);

/// The F# callables of one name in one module or type.
#[derive(Debug, Default)]
struct FsNamed {
    ids: Vec<CallableId>,
    /// Module functions, not members of a type.
    function: bool,
    /// Members an extension adds to a type of another file, whose own
    /// members of the name win.
    extension: bool,
}

/// An F# namespace or module whose names a file sees.
#[derive(Debug, PartialEq, Eq)]
struct FsScope {
    path: String,
    /// Where the `open` or nested `module` that brings it is; `None` for
    /// the file's own namespaces and modules.
    opened: Option<u32>,
    /// The span it is in effect in (`None`: the rest of the file).
    scope: Option<(u32, u32)>,
}

impl FsScope {
    fn implied(path: String) -> Self {
        FsScope {
            path,
            opened: None,
            scope: None,
        }
    }

    /// Whether its names are in scope at byte `site`.
    fn at(&self, site: u32) -> bool {
        self.opened.is_none_or(|at| at <= site)
            && self.scope.is_none_or(|(s, e)| s <= site && site < e)
    }
}

/// The spans in `f` of the F# `type T with …` whose type another file or a
/// library declares, in order.
pub(crate) fn fs_extension_spans(f: &FileFacts) -> Vec<(u32, u32)> {
    if f.language != "fsharp" {
        return Vec::new();
    }
    let mut spans: Vec<(u32, u32)> = f
        .attributed_containers
        .iter()
        .filter(|c| {
            c.attributes
                .iter()
                .any(|a| a == cgg_core::FSHARP_EXTENSION_ATTR)
        })
        .map(|c| (c.start_byte, c.end_byte))
        .collect();
    spans.sort_unstable();
    spans
}

/// Whether one of `spans`, sorted and apart from each other, holds
/// `start..end`.
pub(crate) fn fs_within(spans: &[(u32, u32)], start: u32, end: u32) -> bool {
    let after = spans.partition_point(|s| s.0 <= start);
    after > 0 && end <= spans[after - 1].1
}

/// The F# modules `f` records with their spans.
fn fs_module_containers(
    f: &FileFacts,
) -> impl Iterator<Item = &cgg_core::AttributedContainer> {
    f.attributed_containers.iter().filter(|c| {
        c.attributes
            .iter()
            .any(|a| a == cgg_core::FSHARP_MODULE_ATTR)
    })
}

/// Adds an F# module path and every path around it.
fn add_module_path(modules: &mut HashSet<String>, path: &str) {
    let mut path = path;
    while !path.is_empty() && !modules.contains(path) {
        modules.insert(path.to_string());
        path = path.rsplit_once('.').map_or("", |(p, _)| p);
    }
}

/// A function of an Elixir module.
#[derive(Debug)]
struct ExFunc {
    id: CallableId,
    /// Parameters and how many have a default; `None` when unread.
    params: Option<(u32, u32)>,
    private: bool,
    /// Written in a `quote`.
    quoted: bool,
}

impl ExFunc {
    /// Whether a call of `arity` arguments may be this function.
    fn takes(&self, arity: Option<u32>) -> bool {
        match (self.params, arity) {
            (Some((total, defaults)), Some(a)) => a <= total && a + defaults >= total,
            _ => true,
        }
    }
}

/// An Elixir `import` (or `use`, `used`) of a file.
#[derive(Debug)]
struct ExImport {
    /// It is in effect from here on.
    from: u32,
    scope: Option<(u32, u32)>,
    module: String,
    list: Option<cgg_core::ImportList>,
    used: bool,
}

/// Whether an Elixir `only:`/`except:` list lets `name`/`arity` through.
pub(crate) fn elixir_list_admits(
    list: &cgg_core::ImportList,
    name: &str,
    arity: Option<u32>,
) -> bool {
    match arity {
        Some(a) => list.admits(&format!("{name}/{a}"), false),
        None => list.hiding || list.admits(name, false),
    }
}

/// Zig bindings of one name written inside functions, each with the block
/// it is in scope in.
type ScopedZigBinds = Vec<((u32, u32), ZigBind)>;

/// The module an Elixir alias (or PHP `use`) names at byte `site`: the one scoped most
/// narrowly around it, else the file's (the last written).
fn visible_alias(v: &[ScopedAlias], site: u32) -> Option<&String> {
    v.iter()
        .enumerate()
        .filter(|(_, (scope, _))| scope.is_none_or(|(s, e)| s <= site && site < e))
        .min_by_key(|(n, (scope, _))| {
            (
                scope.map_or(u32::MAX, |(s, e)| e - s),
                std::cmp::Reverse(*n),
            )
        })
        .map(|(_, (_, m))| m)
}

/// A Scala base name resolved to types, and whether only a by-name
/// fallback found them.
type ScalaTypes = (Vec<usize>, bool);

/// Where a Zig receiver's type leads (WS14b).
enum ZigTy {
    /// A container type: file and body span.
    Container(FileId, u32, u32),
    /// A file (a file is a struct).
    File(FileId),
    /// A dependency.
    External(String),
}

/// A Zig file-level name bound to another file or a path.
#[derive(Debug, Clone)]
enum ZigBind {
    /// `@import("x")`, as written.
    Import(String),
    /// `a.b.c`, a path through this file's other bindings.
    Alias(String),
    /// `@import("x").a.b`: members of an imported file.
    ImportMember(String, String),
    /// `List(u8)`, `Pool.init()`: what a call builds, arguments dropped.
    Instance(String),
}

impl ZigBind {
    fn same_as(&self, other: &ZigBind) -> bool {
        match (self, other) {
            (ZigBind::Import(a), ZigBind::Import(b))
            | (ZigBind::Alias(a), ZigBind::Alias(b))
            | (ZigBind::Instance(a), ZigBind::Instance(b)) => a == b,
            (ZigBind::ImportMember(a, m), ZigBind::ImportMember(b, n)) => {
                a == b && m == n
            }
            _ => false,
        }
    }
}

/// A library's exported namespace: name → the callables it denotes.
type Namespace = HashMap<String, Vec<CallableId>>;

/// The spans of one Zig file's containers, by path.
type ZigSpans<'a> = HashMap<&'a str, Vec<(u32, u32)>>;

/// How many subclasses' subs a call to a method the base only asks for may
/// reach.
const PERL_DERIVED_CAP: usize = 8;

/// Whole-tree index, built once per run.
#[derive(Debug, Default)]
pub(crate) struct LibIndex<'a> {
    pub(crate) clojure: crate::clojure_ns::ClojureVars,
    dart_by_path: HashMap<PathBuf, FileId>,
    dart_files: HashMap<FileId, DartFile>,
    /// Package name → its root directories (several pubspecs may share a
    /// name — templates, fixtures).
    dart_pkg_roots: HashMap<String, Vec<PathBuf>>,
    /// `library a.b;` name → files declaring it.
    dart_library_names: HashMap<String, Vec<FileId>>,
    /// File → the top-level callables it declares, by simple name.
    dart_top: HashMap<FileId, HashMap<&'a str, Vec<CallableId>>>,
    /// File → the top-level types it declares.
    dart_types: HashMap<FileId, HashSet<&'a str>>,
    /// Every type name some Dart file of the tree declares.
    dart_all_types: HashSet<&'a str>,
    /// File → the type names it writes ([`FileFacts::written_types`]).
    dart_written: HashMap<FileId, HashSet<&'a str>>,
    /// Members `extension`s declare: called on a value of any type.
    dart_extension_members: HashSet<&'a str>,
    /// File → every simple name any callable of it carries.
    dart_any: HashMap<FileId, HashSet<&'a str>>,
    /// The members of each file, as (class, name).
    dart_owned: HashMap<FileId, HashSet<(&'a str, &'a str)>>,
    paths: HashMap<FileId, &'a Path>,
    /// Groovy: a Jenkins shared library's root and the name of a step
    /// (`vars/build.groovy`) → the step's `call`s.
    groovy_steps: HashMap<(&'a Path, &'a str), Vec<CallableId>>,
    /// Groovy: class → the types whose members it answers with beside its
    /// own (`cgg_lang::plugins::GROOVY_LENT_KIND`), by last segment.
    groovy_lent: HashMap<&'a str, Vec<&'a str>>,
    /// Zig: normalized path → file.
    zig_by_path: HashMap<PathBuf, FileId>,
    /// Zig: each file's top-level `const NAME = @import(…)` /
    /// `const NAME = a.b` bindings.
    zig_binds: HashMap<FileId, HashMap<String, ZigBind>>,
    /// Zig: each file's bindings written inside a function, by name, with
    /// the block each is in scope in (`ImportRecord::scope`).
    zig_scoped_binds: HashMap<FileId, HashMap<String, ScopedZigBinds>>,
    /// Zig: modules build scripts declare, `(build dir, name, root)`.
    zig_modules: Vec<(PathBuf, String, PathBuf)>,
    /// Zig: every file stem and directory name of a Zig file.
    zig_names: HashSet<String>,
    /// Zig: file → callables not nested in another, by simple name.
    zig_top: HashMap<FileId, HashMap<&'a str, Vec<CallableId>>>,
    /// Zig: file → its named container types (`Outer.Inner`, a
    /// `@This()` alias) and their body spans (WS14b).
    zig_types: HashMap<FileId, ZigSpans<'a>>,
    /// The containers of each Zig file and the functions declaring some,
    /// smallest first: what a type name is looked up through, from the
    /// inside out.
    zig_around: HashMap<FileId, Vec<(&'a str, u32, u32)>>,
    /// The span of every container of each Zig file.
    zig_containers: HashMap<FileId, Vec<(u32, u32)>>,
    /// Zig: `(file, container body span)` → the callables declared
    /// directly in that container, by simple name.
    zig_members: HashMap<(FileId, u32, u32), HashMap<&'a str, Vec<CallableId>>>,
    /// Zig: callable → its byte span.
    zig_spans: HashMap<CallableId, (u32, u32)>,
    /// Zig: functions returning `type` (generic type constructors).
    zig_type_fns: HashSet<CallableId>,
    /// What each of those returns (`FileFacts::zig_type_results`).
    zig_type_results: HashMap<CallableId, String>,
    /// Zig: function → its declared return type, optional / pointer /
    /// error-union markers peeled (`!?*IO` → `IO`, `@This()` → `@This`).
    zig_returns: HashMap<CallableId, String>,
    /// Zig: callable → its file.
    zig_file_of: HashMap<CallableId, FileId>,
    /// Zig: `(file, container body span)` → its value declarations by
    /// name, as written (`frame` → `Functions(@This()).frame`).
    zig_decls: HashMap<(FileId, u32, u32), HashMap<&'a str, String>>,
    /// Zig: `(file, container start, u32::MAX for the file)` → its fields
    /// and values, by name (`FileFacts::zig_values`).
    zig_values: HashMap<(FileId, u32), HashMap<&'a str, &'a cgg_core::ZigValue>>,
    /// Zig: file → its facts, for the receivers of its calls.
    zig_facts: HashMap<FileId, &'a FileFacts>,
    /// Zig: functions returning a type they are handed: the parameter's
    /// position and their number of parameters.
    zig_param_returns: HashMap<CallableId, (u32, u32)>,
    /// Perl: `(package, sub name)` → its subs (`main` for none).
    perl_subs: HashMap<(String, String), Vec<CallableId>>,
    /// Perl: every package a `package` statement of the tree declares.
    perl_packages: HashSet<String>,
    /// Perl: package → its bases and composed roles, in declaration
    /// order (`use parent`, `@ISA`, `extends`, `with`, …).
    perl_isa: HashMap<String, Vec<String>>,
    /// Perl: package → the packages naming it as a base or role.
    perl_derived: HashMap<String, Vec<String>>,
    /// Scala: every class / trait / object / anonymous class (WS14b).
    scala_types: Vec<ScalaType<'a>>,
    /// By type, [`Self::scala_bases`] and [`Self::scala_line`], each read
    /// when first asked for.
    scala_bases: Vec<OnceLock<Vec<Option<ScalaTypes>>>>,
    scala_lines: Vec<OnceLock<(Vec<usize>, bool)>>,
    /// Scala: fully qualified name → types carrying it.
    scala_by_fqn: HashMap<String, Vec<usize>>,
    /// Scala: simple name → named types.
    scala_by_name: HashMap<&'a str, Vec<usize>>,
    /// Scala: file → its types, in source order.
    scala_file_types: HashMap<FileId, Vec<usize>>,
    /// Scala: file → the spans of those types, in the same order.
    scala_bodies: HashMap<FileId, cgg_core::nesting::NestedSpans>,
    /// Scala: file and simple name → its named types, in source order.
    scala_named_here: HashMap<FileId, HashMap<&'a str, Vec<usize>>>,
    /// File → the type names it writes ([`FileFacts::written_types`]).
    scala_written: HashMap<FileId, HashSet<&'a str>>,
    /// Scala: file → import table.
    scala_imports: HashMap<FileId, ScalaImports>,
    /// Scala: type → the callables declared directly in it, by name.
    scala_members: HashMap<usize, HashMap<&'a str, Vec<CallableId>>>,
    /// Scala: method name → the extensions declaring it (an implicit
    /// class's member, an `extension` clause's).
    scala_extensions: HashMap<&'a str, Vec<ScalaExtension>>,
    /// Scala: `(type, field)` of the values its types declare.
    scala_fields: HashSet<(&'a str, &'a str)>,
    /// Scala: every package the tree declares (JVM packages of its
    /// Java / Kotlin files too), with each of their ancestors.
    scala_packages: HashSet<String>,
    /// Exported namespaces, computed on first use, and whether some
    /// export chain leaves the tree.
    ns_cache: Mutex<HashMap<FileId, (Arc<Namespace>, bool)>>,
    /// Elixir: function name → every function of that name.
    ex_names: HashMap<String, HashMap<String, Vec<ExFunc>>>,
    /// Elixir: file → what its `import`s and `use`s bring in.
    ex_imports: HashMap<FileId, Vec<ExImport>>,
    /// Elixir: every module the tree defines, by full name (`A.B.C`).
    ex_modules: HashSet<String>,
    /// Elixir: module scopes as qualified names spell them (`A.B::C` for
    /// `C` nested in `A.B`).
    ex_scopes: HashSet<String>,
    /// Elixir: file → `alias` name → full module.
    /// Per file, alias → the modules it names, each with the span it is
    /// scoped to (`None`: the whole file; see `ImportRecord::scope`).
    ex_aliases: HashMap<FileId, HashMap<String, Vec<ScopedAlias>>>,
    /// Elixir: module → modules its file `use`s.
    ex_uses: HashMap<String, Vec<String>>,
    /// Erlang: `(module, function)` → its definitions, and every module,
    /// for `:mod.f()` written in Elixir.
    erl_funcs: HashMap<(String, String), Vec<CallableId>>,
    erl_modules: HashSet<String>,
    /// F#: name → module path → the functions of that name it declares
    /// (`f`, `A.B.Mod` for `A.B.Mod.f`), and a type's members (`M`, `T`).
    fs_names: HashMap<String, HashMap<String, FsNamed>>,
    /// F#: every namespace and module path the tree declares.
    fs_modules: HashSet<String>,
    /// F#: file → the modules whose names are in scope there: its own
    /// namespaces and modules (every prefix), then its `open`s in order.
    fs_contexts: HashMap<FileId, Vec<FsScope>>,
    /// F# `module L = A.B` per file: `(file, "L") -> "A.B"`.
    fs_abbrevs: HashMap<(FileId, String), String>,
    /// What a name means in each Haskell module.
    pub(crate) haskell: crate::haskell_modules::HaskellModules<'a>,
}

impl<'a> LibIndex<'a> {
    pub(crate) fn build(graph: &'a Graph, facts: &'a [FileFacts]) -> Self {
        let mut ix = LibIndex::default();
        ix.build_zig(graph, facts);
        ix.build_perl(graph, facts);
        ix.build_scala(graph, facts);
        ix.build_elixir(graph, facts);
        ix.build_fsharp(graph, facts);
        ix.build_dart_callables(graph);
        ix.build_dart(facts);
        ix.build_groovy(graph, facts);
        ix.haskell = crate::haskell_modules::HaskellModules::build(graph, facts);
        ix.clojure = crate::clojure_ns::ClojureVars::build(graph, facts);
        ix
    }

    fn build_groovy(&mut self, graph: &'a Graph, facts: &'a [FileFacts]) {
        for f in facts.iter().filter(|f| f.language == "groovy") {
            for v in &f.view_refs {
                if v.kind != cgg_lang::plugins::GROOVY_LENT_KIND {
                    continue;
                }
                let last = |t: &'a str| t.rsplit('.').next().unwrap_or(t);
                let lent = self.groovy_lent.entry(last(&v.name)).or_default();
                for t in v.detail.lines().map(last) {
                    if !lent.contains(&t) {
                        lent.push(t);
                    }
                }
            }
        }
        for c in graph.callables.values() {
            if c.simple_name == "call"
                && c.qualified_name == "call"
                && c.language == "groovy"
                && let Some(path) = graph.files.get(&c.file).map(|f| f.path.as_path())
                && let Some(step) = path.file_stem().and_then(|s| s.to_str())
                && let Some(vars) = path.parent()
                && vars.file_name().is_some_and(|d| d == "vars")
                && let Some(root) = vars.parent()
            {
                self.groovy_steps
                    .entry((root, step))
                    .or_default()
                    .push(c.id);
            }
        }
        for v in self.groovy_steps.values_mut() {
            v.sort_unstable_by_key(|c| c.as_u64());
        }
    }

    /// The types that lend the Groovy class `class` their members.
    pub(crate) fn groovy_lent(&self, class: &str) -> &[&'a str] {
        self.groovy_lent.get(class).map_or(&[], Vec::as_slice)
    }

    /// Whether some Groovy class has such members.
    pub(crate) fn groovy_lends(&self) -> bool {
        !self.groovy_lent.is_empty()
    }

    /// The `call`s of the step `name` of the shared library whose `vars`
    /// directory holds the script `caller` (`notify 'x'` runs
    /// `vars/notify.groovy`).
    pub(crate) fn groovy_step(
        &self,
        caller: &'a Path,
        name: &'a str,
    ) -> Option<&Vec<CallableId>> {
        let vars = caller.parent()?;
        (vars.file_name()? == "vars")
            .then(|| self.groovy_steps.get(&(vars.parent()?, name)))
            .flatten()
    }

    /// Only what [`Self::type_outside`] reads.
    pub(crate) fn of_types(graph: &'a Graph, facts: &'a [FileFacts]) -> Self {
        let mut ix = LibIndex::default();
        ix.build_scala(graph, facts);
        ix.build_dart(facts);
        ix
    }

    /// Whether the type `ty`, as `file` writes it (`Client`, Dart
    /// `http.Client`), is one its imports bring from outside the tree.
    pub(crate) fn type_outside(&self, file: FileId, lang: &str, ty: &str) -> bool {
        match lang {
            "dart" => match ty.split_once('.') {
                Some((prefix, _)) => {
                    let lib = self.dart_library_of(file);
                    self.dart_files.get(&lib).is_some_and(|df| {
                        let mut named =
                            df.imports.iter().filter(|d| d.prefix == prefix).peekable();
                        named.peek().is_some()
                            && named.all(|d| {
                                matches!(*self.target_of(lib, d), Target::External(_))
                            })
                    })
                }
                None => self.dart_outside_type(file, ty).is_some(),
            },
            "scala" => {
                let head = ty.split('.').next().unwrap_or(ty);
                self.scala_imports
                    .get(&file)
                    .and_then(|im| im.exact.get(head))
                    .is_some_and(|target| {
                        let owner = target.rsplit_once('.').map_or("", |(o, _)| o);
                        let pkg = self
                            .scala_file_types
                            .get(&file)
                            .and_then(|t| t.first())
                            .map_or("", |&i| self.scala_types[i].package);
                        let relative = format!("{pkg}.{owner}");
                        !owner.is_empty()
                            && [owner, relative.as_str()].iter().all(|o| {
                                !self.scala_packages.contains(*o)
                                    && !self.scala_by_fqn.contains_key(*o)
                            })
                    })
            }
            _ => false,
        }
    }

    fn build_dart_callables(&mut self, graph: &'a Graph) {
        let ix = self;
        // Top-level: a callable no other callable of its file contains,
        // with no owner in its qualified name.
        let mut spans: HashMap<FileId, Vec<(u32, u32)>> = HashMap::new();
        // Synthetic callables (`--module-scope-calls`' file-wide
        // `<module>`) contain nothing: as a container they would make
        // every top-level definition nested.
        for c in graph
            .callables
            .values()
            .filter(|c| c.language == "dart" && !c.synthetic)
        {
            spans
                .entry(c.file)
                .or_default()
                .push((c.start_byte, c.end_byte));
        }
        let mut ids: Vec<&cgg_core::graph::CallableNode> = graph
            .callables
            .values()
            .filter(|c| c.language == "dart")
            .collect();
        ids.sort_by_key(|c| (c.file, c.start_byte, c.id));
        for c in ids {
            ix.dart_any
                .entry(c.file)
                .or_default()
                .insert(c.simple_name.as_str());
            if let Some((owner, name)) =
                crate::names::split_last_segment(&c.qualified_name)
            {
                ix.dart_owned
                    .entry(c.file)
                    .or_default()
                    .insert((owner, name));
            }
            // `Foo(1)` enters the unnamed constructor of `Foo`, a top-level
            // name of the file.
            let constructs = crate::names::split_last_segment(&c.qualified_name)
                .is_some_and(|(owner, name)| owner == name);
            if constructs {
                ix.dart_top
                    .entry(c.file)
                    .or_default()
                    .entry(c.simple_name.as_str())
                    .or_default()
                    .push(c.id);
                continue;
            }
            // A method whose class the plugin missed (a parse error) also
            // carries a bare qualified name; its kind says what it is.
            if c.qualified_name != c.simple_name
                || matches!(
                    c.kind,
                    cgg_core::graph::CallableKind::Method
                        | cgg_core::graph::CallableKind::Property
                        | cgg_core::graph::CallableKind::Destructor
                )
            {
                continue;
            }
            let nested = spans.get(&c.file).is_some_and(|v| {
                v.iter().any(|&(s, e)| {
                    s <= c.start_byte
                        && c.end_byte <= e
                        && (s, e) != (c.start_byte, c.end_byte)
                })
            });
            if nested {
                continue;
            }
            ix.dart_top
                .entry(c.file)
                .or_default()
                .entry(c.simple_name.as_str())
                .or_default()
                .push(c.id);
        }
    }

    fn build_dart(&mut self, facts: &'a [FileFacts]) {
        let ix = self;
        for f in facts.iter().filter(|f| f.language == "dart") {
            ix.paths.insert(f.file, f.path.as_path());
            let types = f.declared_types.iter().map(String::as_str);
            ix.dart_all_types.extend(types.clone());
            ix.dart_types.insert(f.file, types.collect());
            // `Foo()` of a class that writes no constructor is found, and
            // enters nothing.
            for class in &f.silent_constructors {
                let top = ix.dart_top.entry(f.file).or_default();
                top.entry(class.as_str()).or_default();
            }
            ix.dart_written
                .insert(f.file, f.written_types.iter().map(String::as_str).collect());
            ix.dart_extension_members.extend(
                f.definitions
                    .iter()
                    .filter(|d| d.qualified_name == d.simple_name)
                    .map(|d| d.simple_name.as_str()),
            );
            ix.dart_by_path.entry(normalize(&f.path)).or_insert(f.file);
            let mut df = DartFile::default();
            // Directives in source order; `show`/`hide` follow the
            // directive they belong to.
            let mut last: Option<(bool, usize)> = None;
            for imp in &f.imports {
                let uri = imp.path.trim();
                match imp.kind.as_str() {
                    "import" | "export" => {
                        let d = Directive {
                            uri: uri.to_string(),
                            prefix: imp.alias.trim().to_string(),
                            ..Directive::default()
                        };
                        if imp.kind == "import" {
                            df.imports.push(d);
                            last = Some((true, df.imports.len() - 1));
                        } else {
                            df.exports.push(d);
                            last = Some((false, df.exports.len() - 1));
                        }
                    }
                    "show" | "hide" => {
                        let Some((is_import, i)) = last else { continue };
                        let d = if is_import {
                            &mut df.imports[i]
                        } else {
                            &mut df.exports[i]
                        };
                        if d.uri != uri {
                            continue;
                        }
                        let names = imp
                            .alias
                            .split(',')
                            .map(|n| n.trim().to_string())
                            .filter(|n| !n.is_empty());
                        if imp.kind == "show" {
                            d.show.get_or_insert_with(HashSet::new).extend(names);
                        } else {
                            d.hide.extend(names);
                        }
                    }
                    "part" => df.parts.push(uri.to_string()),
                    "part-of" => df.part_of = Some(uri.to_string()),
                    "part-of-library" => df.part_of_library = Some(uri.to_string()),
                    "library" => ix
                        .dart_library_names
                        .entry(uri.to_string())
                        .or_default()
                        .push(f.file),
                    "package-root" => {
                        if let Some(name) = f.packages.first() {
                            let roots =
                                ix.dart_pkg_roots.entry(name.clone()).or_default();
                            let root = normalize(Path::new(uri));
                            if !roots.contains(&root) {
                                roots.push(root);
                            }
                        }
                    }
                    _ => {}
                }
            }
            ix.dart_files.insert(f.file, df);
        }
        for roots in ix.dart_pkg_roots.values_mut() {
            roots.sort();
        }
        // Resolve every directive's target once.
        let mut files: Vec<FileId> = ix.dart_files.keys().copied().collect();
        files.sort();
        for f in &files {
            let df = &ix.dart_files[f];
            let imports: Vec<Target> = df
                .imports
                .iter()
                .map(|d| ix.dart_target(*f, &d.uri))
                .collect();
            let exports: Vec<Target> = df
                .exports
                .iter()
                .map(|d| ix.dart_target(*f, &d.uri))
                .collect();
            let library = ix.dart_library_of(*f);
            if let Some(df) = ix.dart_files.get_mut(f) {
                for (d, t) in df.imports.iter_mut().zip(imports) {
                    d.target = Some(t);
                }
                for (d, t) in df.exports.iter_mut().zip(exports) {
                    d.target = Some(t);
                }
                df.library = Some(library);
            }
        }
        for f in &files {
            let lib_files = ix.dart_library_files_uncached(*f);
            let missing_part = ix.dart_files.get(f).is_some_and(|df| {
                df.parts
                    .iter()
                    .any(|p| !matches!(ix.dart_target(*f, p), Target::File(_)))
            });
            if let Some(df) = ix.dart_files.get_mut(f) {
                df.library_files = lib_files;
                df.missing_part = missing_part;
            }
        }
    }

    fn target_of<'d>(&self, from: FileId, d: &'d Directive) -> Cow<'d, Target> {
        match &d.target {
            Some(t) => Cow::Borrowed(t),
            None => Cow::Owned(self.dart_target(from, &d.uri)),
        }
    }

    /// Where `uri`, written in `from`, leads.
    fn dart_target(&self, from: FileId, uri: &str) -> Target {
        let uri = uri.trim();
        if uri.starts_with("dart:") {
            return Target::External(uri.to_string());
        }
        if let Some(rest) = uri.strip_prefix("package:") {
            let (name, sub) = rest.split_once('/').unwrap_or((rest, ""));
            let Some(roots) = self.dart_pkg_roots.get(name) else {
                return Target::External(uri.to_string());
            };
            // Several packages of one name: the one the importer sits in,
            // else the one sharing the longest directory prefix with it.
            let here = self.paths.get(&from).map(|p| normalize(p));
            let root = roots
                .iter()
                .max_by_key(|r| {
                    here.as_ref().map_or(0, |h| {
                        h.components()
                            .zip(r.components())
                            .take_while(|(a, b)| a == b)
                            .count()
                    })
                })
                .cloned();
            let Some(root) = root else {
                return Target::Unknown;
            };
            return match self
                .dart_by_path
                .get(&normalize(&root.join("lib").join(sub)))
            {
                Some(f) => Target::File(*f),
                None => Target::Unknown,
            };
        }
        if uri.contains(':') {
            // `http:`, `file:`: not a library of the tree.
            return Target::External(uri.to_string());
        }
        let Some(dir) = self.paths.get(&from).and_then(|p| p.parent()) else {
            return Target::Unknown;
        };
        match self.dart_by_path.get(&normalize(&dir.join(uri))) {
            Some(f) => Target::File(*f),
            None => Target::Unknown,
        }
    }

    /// The library a file belongs to: its own file, or the file its
    /// `part of` names.
    fn dart_library_of(&self, f: FileId) -> FileId {
        let Some(df) = self.dart_files.get(&f) else {
            return f;
        };
        if let Some(lib) = df.library {
            return lib;
        }
        if let Some(uri) = &df.part_of
            && let Target::File(lib) = self.dart_target(f, uri)
        {
            return lib;
        }
        if let Some(name) = &df.part_of_library
            && let Some([lib]) = self.dart_library_names.get(name).map(Vec::as_slice)
        {
            return *lib;
        }
        f
    }

    /// The files of library `lib`: itself and its parts.
    fn dart_library_files(&self, lib: FileId) -> Cow<'_, [FileId]> {
        match self.dart_files.get(&lib) {
            Some(df) if !df.library_files.is_empty() => Cow::Borrowed(&df.library_files),
            _ => Cow::Owned(self.dart_library_files_uncached(lib)),
        }
    }

    fn dart_library_files_uncached(&self, lib: FileId) -> Vec<FileId> {
        let mut out = vec![lib];
        if let Some(df) = self.dart_files.get(&lib) {
            for p in &df.parts {
                if let Target::File(f) = self.dart_target(lib, p)
                    && !out.contains(&f)
                {
                    out.push(f);
                }
            }
        }
        out
    }

    /// What library `lib` exports: its own top-level declarations and,
    /// through `export`, everything the libraries it re-exports do
    /// (filtered by `show`/`hide`). Whether some export left the tree is
    /// returned too: a name not found may come from there.
    fn dart_namespace(&self, lib: FileId) -> (Arc<Namespace>, bool) {
        if let Ok(cache) = self.ns_cache.lock()
            && let Some(ns) = cache.get(&lib)
        {
            return ns.clone();
        }
        let mut ns = Namespace::new();
        let mut seen = HashSet::new();
        self.dart_collect(lib, &mut ns, &mut seen, &|_| true, 0);
        let outside = self.dart_exports_outside(lib, &mut HashSet::new(), 0);
        let ns = (Arc::new(ns), outside);
        if let Ok(mut cache) = self.ns_cache.lock() {
            cache.entry(lib).or_insert_with(|| ns.clone());
        }
        ns
    }

    fn dart_collect(
        &self,
        lib: FileId,
        ns: &mut Namespace,
        seen: &mut HashSet<FileId>,
        allow: &dyn Fn(&str) -> bool,
        depth: u8,
    ) {
        if depth > MAX_DEPTH || !seen.insert(lib) {
            return;
        }
        for &f in self.dart_library_files(lib).iter() {
            if let Some(top) = self.dart_top.get(&f) {
                let mut names: Vec<(&&str, &Vec<CallableId>)> = top.iter().collect();
                names.sort_by_key(|(n, _)| **n);
                for (name, cids) in names {
                    if allow(name) {
                        let slot = ns.entry((*name).to_string()).or_default();
                        for c in cids {
                            if !slot.contains(c) {
                                slot.push(*c);
                            }
                        }
                    }
                }
            }
        }
        let Some(df) = self.dart_files.get(&lib) else {
            return;
        };
        for e in &df.exports {
            if let Target::File(t) = *self.target_of(lib, e) {
                let both = |n: &str| allow(n) && e.allows(n);
                self.dart_collect(t, ns, seen, &both, depth + 1);
            }
        }
    }

    /// Whether some export chain from `lib` leaves the tree (or names a
    /// file cgg did not analyze).
    fn dart_exports_outside(
        &self,
        lib: FileId,
        seen: &mut HashSet<FileId>,
        depth: u8,
    ) -> bool {
        if depth > MAX_DEPTH || !seen.insert(lib) {
            return false;
        }
        let Some(df) = self.dart_files.get(&lib) else {
            return false;
        };
        df.exports.iter().any(|e| match &*self.target_of(lib, e) {
            Target::File(t) => self.dart_exports_outside(*t, seen, depth + 1),
            _ => true,
        })
    }

    /// Whether library `lib` provides the type `name`, itself or through
    /// its exports; `None` when a file that may declare it is missing.
    fn dart_provides_type(
        &self,
        lib: FileId,
        name: &str,
        seen: &mut HashSet<FileId>,
    ) -> Option<bool> {
        if !seen.insert(lib) {
            return Some(false);
        }
        let declares = |f: &FileId| {
            self.dart_types
                .get(f)
                .is_some_and(|types| types.contains(name))
        };
        if self.dart_library_files(lib).iter().any(declares) {
            return Some(true);
        }
        let df = self.dart_files.get(&lib)?;
        let mut known = !df.missing_part;
        for e in df.exports.iter().filter(|e| e.allows(name)) {
            match &*self.target_of(lib, e) {
                Target::File(t) => match self.dart_provides_type(*t, name, seen) {
                    Some(true) => return Some(true),
                    Some(false) => {}
                    None => known = false,
                },
                Target::External(_) => {}
                Target::Unknown => known = false,
            }
        }
        known.then_some(false)
    }

    /// Where the type `name`, written in `file` without a prefix, comes from
    /// when that is outside the tree although some file of the tree declares
    /// a type of the name: no file of the library and no import provides it.
    /// `None` when one does, or when a missing file might.
    pub(crate) fn dart_outside_type(&self, file: FileId, name: &str) -> Option<String> {
        if !self.dart_all_types.contains(name)
            || !self.dart_written.get(&file)?.contains(name)
        {
            return None;
        }
        let memo = &self.dart_files.get(&file)?.outside;
        if let Ok(memo) = memo.lock()
            && let Some(known) = memo.get(name)
        {
            return known.clone();
        }
        let origin = self.dart_type_origin(file, name);
        if let Ok(mut memo) = memo.lock() {
            memo.insert(name.to_string(), origin.clone());
        }
        origin
    }

    /// [`Self::dart_outside_type`], read from the imports.
    fn dart_type_origin(&self, file: FileId, name: &str) -> Option<String> {
        let lib = self.dart_library_of(file);
        if self.dart_provides_type(lib, name, &mut HashSet::new())? {
            return None;
        }
        let df = self.dart_files.get(&lib)?;
        // A part whose library was not found.
        if df.part_of.is_some() || df.part_of_library.is_some() {
            return None;
        }
        let mut external = None;
        for d in &df.imports {
            if !d.prefix.is_empty() || !d.allows(name) {
                continue;
            }
            match &*self.target_of(lib, d) {
                Target::File(t) => {
                    if self.dart_provides_type(*t, name, &mut HashSet::new())? {
                        return None;
                    }
                }
                Target::External(u) => {
                    external.get_or_insert_with(|| u.clone());
                }
                Target::Unknown => return None,
            }
        }
        Some(external.unwrap_or_else(|| "dart:core".to_string()))
    }

    /// The imports `file` is under, and the file they are written in.
    fn dart_imports(&self, file: FileId) -> Option<(FileId, &[Directive])> {
        // A part's imports are its library's.
        let lib = self.dart_library_of(file);
        [lib, file]
            .into_iter()
            .filter_map(|f| Some((f, self.dart_files.get(&f)?.imports.as_slice())))
            .find(|(_, imports)| !imports.is_empty())
    }

    /// Whether `file` imports a library under `prefix`.
    pub(crate) fn dart_prefix(&self, file: FileId, prefix: &str) -> bool {
        self.dart_imports(file)
            .is_some_and(|(_, imports)| imports.iter().any(|d| d.prefix == prefix))
    }

    /// Whether a library `file` imports under `prefix` provides the type
    /// `name`.
    pub(crate) fn dart_prefix_provides(
        &self,
        file: FileId,
        prefix: &str,
        name: &str,
    ) -> bool {
        self.dart_imports(file).is_some_and(|(from, imports)| {
            imports
                .iter()
                .filter(|d| d.prefix == prefix && d.allows(name))
                .any(|d| match *self.target_of(from, d) {
                    Target::File(t) => {
                        self.dart_provides_type(t, name, &mut HashSet::new())
                            == Some(true)
                    }
                    _ => false,
                })
        })
    }

    /// Which of the files `declaring` the top-level `name` declare the one
    /// `file` sees: its own library's, else its imports' (those under
    /// `prefix`). `None` when none is seen.
    pub(crate) fn dart_declaring(
        &self,
        file: FileId,
        prefix: Option<&str>,
        name: &str,
        declaring: &[FileId],
    ) -> Option<Vec<FileId>> {
        let lib = self.dart_library_of(file);
        if prefix.is_none() {
            let own = self.dart_library_files(lib);
            let own: Vec<FileId> = declaring
                .iter()
                .copied()
                .filter(|f| own.contains(f))
                .collect();
            if !own.is_empty() {
                return Some(own);
            }
        }
        if name.starts_with('_') {
            return None;
        }
        let (from, imports) = self.dart_imports(file)?;
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        for d in imports {
            if d.prefix == prefix.unwrap_or_default()
                && d.allows(name)
                && let Target::File(t) = *self.target_of(from, d)
            {
                self.dart_exporting(t, name, declaring, &mut seen, &mut found);
            }
        }
        (!found.is_empty()).then_some(found)
    }

    /// Adds to `found` the files `declaring` `name` that library `lib` has or
    /// re-exports it from.
    fn dart_exporting(
        &self,
        lib: FileId,
        name: &str,
        declaring: &[FileId],
        seen: &mut HashSet<FileId>,
        found: &mut Vec<FileId>,
    ) {
        if !seen.insert(lib) {
            return;
        }
        let own = self.dart_library_files(lib);
        let before = found.len();
        found.extend(declaring.iter().copied().filter(|f| own.contains(f)));
        let Some(df) = self.dart_files.get(&lib).filter(|_| found.len() == before) else {
            return;
        };
        for e in df.exports.iter().filter(|e| e.allows(name)) {
            if let Target::File(t) = *self.target_of(lib, e) {
                self.dart_exporting(t, name, declaring, seen, found);
            }
        }
    }

    /// Whether the bare call `r` in the member `caller_qn` of a class names
    /// something the class inherits: neither the library nor an import has a
    /// top-level declaration of the name, and no file that may have one is
    /// missing.
    pub(crate) fn dart_inherits(
        &self,
        file: FileId,
        r: &RefRecord,
        caller_qn: &str,
    ) -> bool {
        let Some((owner, _)) = crate::names::split_last_segment(caller_qn) else {
            return false;
        };
        let lib = self.dart_library_of(file);
        let Some(df) = self.dart_files.get(&lib) else {
            return false;
        };
        let name = r.name.as_str();
        let files = self.dart_library_files(lib);
        let top = |f: &FileId| self.dart_top.get(f).is_some_and(|t| t.contains_key(name));
        let own = |f: &FileId| {
            self.dart_owned
                .get(f)
                .is_some_and(|m| m.contains(&(owner, name)))
        };
        // A part whose library was not found has imports of its own.
        !cgg_lang::receiver::dart_type_name(name)
            && !owner.contains("::")
            && !df.missing_part
            && df.part_of.is_none()
            && df.part_of_library.is_none()
            && !files.iter().any(|f| top(f) || own(f))
            && df
                .imports
                .iter()
                .filter(|d| d.prefix.is_empty() && d.allows(name))
                .all(|d| match &*self.target_of(lib, d) {
                    Target::File(t) => !self.dart_namespace(*t).0.contains_key(name),
                    Target::External(_) => true,
                    Target::Unknown => false,
                })
    }

    /// Whether the Dart file `file` writes the type `name`.
    pub(crate) fn dart_writes(&self, file: FileId, name: &str) -> bool {
        self.dart_written
            .get(&file)
            .is_some_and(|w| w.contains(name))
    }

    /// Library-scope resolution of one Dart call. `None`: not a call this
    /// scope can judge; the resolver's other steps apply.
    pub(crate) fn resolve_dart(
        &self,
        file: FileId,
        r: &RefRecord,
        caller_qn: Option<&str>,
    ) -> Option<Scoped> {
        // The declarations a name was found as, one list per library that
        // has it; an empty one is a class that writes no constructor.
        let bound = |found: Vec<Vec<CallableId>>| {
            let certain = found.len() == 1;
            let cids: Vec<CallableId> = found.into_iter().flatten().collect();
            if cids.is_empty() {
                Scoped::NoCtor
            } else {
                Scoped::Bound { cids, certain }
            }
        };
        let df = self.dart_files.get(&file)?;
        let rh = r.receiver_hint.trim();
        if rh.is_empty() {
            if r.dot_call {
                return None;
            }
            // The file's own declarations are intra-file's to weigh.
            if self
                .dart_any
                .get(&file)
                .is_some_and(|names| names.contains(r.name.as_str()))
            {
                return None;
            }
            // Another part of the same library.
            let lib = self.dart_library_of(file);
            let mut own: Vec<CallableId> = Vec::new();
            let mut silent = false;
            for &f in self.dart_library_files(lib).iter() {
                if let Some(cids) =
                    self.dart_top.get(&f).and_then(|t| t.get(r.name.as_str()))
                {
                    silent |= cids.is_empty();
                    own.extend(cids.iter().copied());
                }
            }
            if !own.is_empty() {
                return Some(Scoped::Bound {
                    cids: own,
                    certain: true,
                });
            }
            if silent {
                return Some(Scoped::NoCtor);
            }
            // A part's imports are its library's.
            let lib_df = self.dart_files.get(&lib).unwrap_or(df);
            let import_file = if lib_df.imports.is_empty() { file } else { lib };
            let imports = if lib_df.imports.is_empty() {
                &df.imports
            } else {
                &lib_df.imports
            };
            let mut found: Vec<Vec<CallableId>> = Vec::new();
            let mut external: Option<String> = None;
            let mut unknown = false;
            for d in imports.iter().filter(|d| d.prefix.is_empty()) {
                if !d.allows(&r.name) {
                    continue;
                }
                match &*self.target_of(import_file, d) {
                    Target::File(t) => {
                        let (ns, outside) = self.dart_namespace(*t);
                        if let Some(cids) = ns.get(r.name.as_str()) {
                            if !found.contains(cids) {
                                found.push(cids.clone());
                            }
                        } else if outside {
                            external.get_or_insert_with(|| d.uri.clone());
                        }
                    }
                    Target::External(u) => {
                        external.get_or_insert_with(|| u.clone());
                    }
                    Target::Unknown => unknown = true,
                }
            }
            return match found.len() {
                0 if unknown => None,
                // A member's bare call may name an inherited member; the
                // plugin records no bases to tell.
                0 if caller_qn.is_some_and(|q| q.contains("::")) => None,
                // `dart:core` is imported implicitly.
                0 => Some(Scoped::External(
                    external.unwrap_or_else(|| "dart:core".to_string()),
                )),
                _ => Some(bound(found)),
            };
        }
        // `p.f()` through an import prefix.
        let lib = self.dart_library_of(file);
        let lib_df = self.dart_files.get(&lib).unwrap_or(df);
        let (import_file, imports) = if lib_df.imports.is_empty() {
            (file, &df.imports)
        } else {
            (lib, &lib_df.imports)
        };
        let head = rh.split('.').next().unwrap_or(rh);
        let prefixed: Vec<&Directive> =
            imports.iter().filter(|d| d.prefix == head).collect();
        if prefixed.is_empty() {
            // A value of a type from outside the tree has none of the
            // members a type of the tree with the same name declares.
            return (!self.dart_extension_members.contains(r.name.as_str()))
                .then(|| self.dart_outside_type(file, rh))
                .flatten()
                .map(Scoped::External);
        }
        let mut found: Vec<Vec<CallableId>> = Vec::new();
        let mut external: Option<String> = None;
        let mut unknown = false;
        let mut first_ws: Option<String> = None;
        for d in &prefixed {
            match &*self.target_of(import_file, d) {
                Target::File(t) => {
                    first_ws.get_or_insert_with(|| d.uri.clone());
                    if rh != head {
                        // `p.Type.m()`: a member, not judged here.
                        unknown = true;
                        continue;
                    }
                    if !d.allows(&r.name) {
                        continue;
                    }
                    let (ns, outside) = self.dart_namespace(*t);
                    if let Some(cids) = ns.get(r.name.as_str()) {
                        if !found.contains(cids) {
                            found.push(cids.clone());
                        }
                    } else if outside {
                        external.get_or_insert_with(|| d.uri.clone());
                    }
                }
                Target::External(u) => {
                    external.get_or_insert_with(|| u.clone());
                }
                Target::Unknown => unknown = true,
            }
        }
        match found.len() {
            1.. => Some(bound(found)),
            _ if unknown => None,
            _ => match (external, first_ws) {
                (Some(u), _) => Some(Scoped::External(u)),
                (None, Some(u)) => Some(Scoped::Refused(u)),
                (None, None) => None,
            },
        }
    }
}

impl<'a> LibIndex<'a> {
    fn build_scala(&mut self, graph: &'a Graph, facts: &'a [FileFacts]) {
        if !facts.iter().any(|f| f.language == "scala") {
            return;
        }
        for f in facts.iter().filter(|f| f.language == "scala") {
            for t in &f.type_spans {
                let i = self.scala_types.len();
                self.scala_types.push(ScalaType {
                    file: f.file,
                    path: t.name.as_str(),
                    package: t.package.as_str(),
                    kind: t.kind.as_str(),
                    bases: &t.bases,
                    self_types: &t.self_types,
                    span: (t.start_byte, t.end_byte),
                });
                self.scala_file_types.entry(f.file).or_default().push(i);
                if !t.name.is_empty() {
                    let fqn = if t.package.is_empty() {
                        t.name.clone()
                    } else {
                        format!("{}.{}", t.package, t.name)
                    };
                    self.scala_by_fqn.entry(fqn).or_default().push(i);
                    let simple = t.name.rsplit('.').next().unwrap_or(&t.name);
                    self.scala_by_name.entry(simple).or_default().push(i);
                    let here = self.scala_named_here.entry(f.file).or_default();
                    here.entry(simple).or_default().push(i);
                }
            }
            self.scala_fields.extend(f.class_fields.iter().map(|c| {
                let owner = c.class_qn.rsplit("::").next().unwrap_or(&c.class_qn);
                (owner, c.field_name.as_str())
            }));
            self.scala_written
                .insert(f.file, f.written_types.iter().map(String::as_str).collect());
            let mut im = ScalaImports::default();
            for imp in f.imports.iter().filter(|i| i.kind == "import") {
                match imp.scope {
                    Some(span) => im.scoped.push((span, imp.clone())),
                    None => scala_import(imp, &mut im),
                }
            }
            self.scala_imports.insert(f.file, im);
        }
        let mut pkgs: Vec<&str> = Vec::new();
        for f in facts {
            match f.language.as_str() {
                "scala" => {
                    pkgs.extend(f.type_spans.iter().map(|t| t.package.as_str()));
                    pkgs.extend(
                        f.imports
                            .iter()
                            .filter(|i| i.kind == "scala-package")
                            .map(|i| i.path.as_str()),
                    );
                }
                "java" | "kotlin" => pkgs.extend(f.packages.iter().map(String::as_str)),
                _ => {}
            }
        }
        for p in pkgs {
            let mut cur = p;
            while !cur.is_empty() && self.scala_packages.insert(cur.to_string()) {
                cur = cur.rsplit_once('.').map_or("", |(a, _)| a);
            }
        }
        let mut ids: Vec<&cgg_core::graph::CallableNode> = graph
            .callables
            .values()
            .filter(|c| c.language == "scala")
            .filter(|c| !c.attributes.iter().any(|a| a == cgg_core::NESTED_FN_ATTR))
            .collect();
        ids.sort_by_key(|c| (c.file, c.start_byte, c.id));
        let clauses: HashMap<(FileId, u32), &str> = facts
            .iter()
            .filter(|f| f.language == "scala")
            .flat_map(|f| f.view_refs.iter().map(move |v| (f.file, v)))
            .filter(|(_, v)| v.kind == cgg_lang::plugins::scala::EXTENSION_METHOD_KIND)
            .map(|(file, v)| ((file, v.site_byte), v.detail.as_str()))
            .collect();
        let types = self.scala_types.len();
        self.scala_bases.resize_with(types, OnceLock::new);
        self.scala_lines.resize_with(types, OnceLock::new);
        // An extension of a `type` alias is one of what it stands for.
        let aliases = crate::scala_values::Aliases::build(facts);
        let file_of: HashMap<FileId, &FileFacts> =
            facts.iter().map(|f| (f.file, f)).collect();
        let extension_of = |file: FileId, header: &str| match extension_of(header) {
            ExtensionOf::Type(t) if !aliases.is_empty() => {
                let head = t.split('[').next().unwrap_or(&t).trim();
                let class = file_of
                    .get(&file)
                    .and_then(|f| aliases.target(f, None, head))
                    .map(|(t, _)| t);
                ExtensionOf::Type(class.map_or(t.clone(), str::to_string))
            }
            of => of,
        };
        // Implicit classes, by type, with the type their value has.
        let mut implicit: Vec<(usize, FileId, ExtensionOf, bool)> = Vec::new();
        self.scala_bodies = self
            .scala_file_types
            .iter()
            .map(|(file, here)| {
                let spans = here.iter().map(|&i| self.scala_types[i].span).collect();
                (*file, cgg_core::nesting::NestedSpans::new(spans))
            })
            .collect();
        for c in ids {
            if let Some(header) = clauses.get(&(c.file, c.start_byte)) {
                let of = extension_of(c.file, header);
                let ext = ScalaExtension::new(c, of);
                let name = c.simple_name.as_str();
                self.scala_extensions.entry(name).or_default().push(ext);
            }
            let mut around = self.scala_holding(c.file, c.start_byte);
            // One that spans nothing may also stand at the end of a body.
            if c.start_byte == c.end_byte && c.start_byte > 0 {
                around.extend(self.scala_holding(c.file, c.start_byte - 1));
                around.sort_unstable();
            }
            let inner = around
                .into_iter()
                .filter(|&i| {
                    let (s, e) = self.scala_types[i].span;
                    s <= c.start_byte && c.end_byte <= e
                })
                .min_by_key(|&i| {
                    let (s, e) = self.scala_types[i].span;
                    (e - s, s)
                });
            if let Some(i) = inner {
                if c.kind == cgg_core::graph::CallableKind::Constructor
                    && let Some((mods, header)) = c.signature_hint.split_once("class ")
                    && mods.split_whitespace().any(|w| w == "implicit")
                    && let Some(at) = header.find(['[', '('])
                {
                    implicit.push((
                        i,
                        c.file,
                        extension_of(c.file, &header[at..]),
                        false,
                    ));
                }
                self.scala_members
                    .entry(i)
                    .or_default()
                    .entry(c.simple_name.as_str())
                    .or_default()
                    .push(c.id);
            }
        }
        // `implicit def ops(x: T): Ops`: what `Ops` declares is `T`'s too.
        for (f, d, made) in facts.iter().flat_map(|f| {
            let converts = crate::member_types::scala_conversions(f);
            converts.map(move |(d, made)| (f, d, made))
        }) {
            let params = d.signature_hint.split_once(d.simple_name.as_str());
            let of = extension_of(f.file, params.map_or("", |(_, p)| p));
            for t in self
                .scala_class_seen_from(f.file, made)
                .into_iter()
                .flat_map(|(types, _)| types)
            {
                implicit.push((t, f.file, of.clone(), true));
            }
        }
        for (i, file, of, converted) in implicit {
            for (name, ids) in self.scala_members.get(&i).into_iter().flatten() {
                let exts = ids.iter().filter_map(|id| graph.callables.get(id));
                let exts = exts
                    .filter(|c| c.kind != cgg_core::graph::CallableKind::Constructor)
                    .map(|c| ScalaExtension {
                        id: c.id,
                        file,
                        of: of.clone(),
                        converted,
                    });
                self.scala_extensions.entry(name).or_default().extend(exts);
            }
        }
    }

    /// The extensions `r` may call on a receiver typed as its hint: those
    /// for that type or one it derives from, and whether each other one is
    /// refused ([`ScalaReceiver`]). `None` where no extension has the name,
    /// or the type declares a member of it.
    pub(crate) fn scala_extensions_for(
        &self,
        file: FileId,
        r: &RefRecord,
    ) -> Option<ScalaReceiver> {
        // What every value has is no extension's.
        if cgg_core::stdlib::is_receiver_object_method("scala", &r.name) {
            return None;
        }
        let exts = self.scala_extensions.get(r.name.as_str())?;
        let rh = r.receiver_hint.trim();
        let ty = scala_type_name(rh);
        if ty.is_empty() || !cgg_core::looks_like_type_name(ty) {
            return None;
        }
        let of = self.scala_class_seen_from(file, ty);
        // An object of the name may be the receiver itself (`Foo.bar()`).
        let objects = self.scala_by_name.get(ty).into_iter().flatten();
        let objects = objects.filter(|&&t| self.scala_types[t].kind == "object");
        let classes = of.iter().flat_map(|(types, _)| types);
        if classes
            .chain(objects)
            .any(|&t| self.scala_member(t, &r.name).is_some())
        {
            return None;
        }
        let closed =
            of.is_none() && scala_final(ty) && !self.scala_by_name.contains_key(ty);
        // The receiver's type and every one it derives from: in the tree
        // (`true`), and by the names written. A base found by its simple
        // name alone neither applies an extension nor refuses one.
        let mut line: HashMap<usize, bool> = HashMap::new();
        let mut names: HashSet<&str> = HashSet::from([ty]);
        let mut todo: Vec<(usize, bool)> = Vec::new();
        if let Some((types, guessed)) = &of {
            todo.extend(types.iter().map(|&t| (t, !guessed)));
        }
        while let Some((t, sure)) = todo.pop() {
            if line.get(&t).is_some_and(|&s| s || !sure) {
                continue;
            }
            line.insert(t, sure);
            let bases = self.scala_types[t].bases.iter();
            let bases = bases.chain(self.scala_types[t].self_types);
            names.extend(bases.map(|b| scala_type_name(b)));
            for (ts, guessed) in self.scala_bases(t).iter().flatten() {
                todo.extend(ts.iter().map(|&u| (u, sure && !guessed)));
            }
        }
        let mut out = ScalaReceiver::default();
        let field = names
            .iter()
            .any(|t| self.scala_fields.contains(&(*t, r.name.as_str())));
        if field {
            out.refused = exts.iter().map(|e| e.id).collect();
            return Some(out);
        }
        for e in exts {
            let takes = match &e.of {
                ExtensionOf::Unread => continue,
                // Any type's: certain to apply to a type known to have no
                // such member itself.
                ExtensionOf::Any if of.is_some() => {
                    out.taken.push(e.id);
                    continue;
                }
                ExtensionOf::Any => continue,
                ExtensionOf::Type(t) => t.as_str(),
            };
            let simple = scala_type_name(takes);
            let theirs = self.scala_class_seen_from(e.file, takes);
            let known = theirs.is_some()
                || scala_final(simple) && !self.scala_by_name.contains_key(simple);
            let (applies, may) = match &theirs {
                Some((ts, _)) => {
                    let on = |t| line.get(t).copied();
                    let sure = ts.iter().any(|t| on(t) == Some(true));
                    (sure, ts.iter().any(|t| on(t).is_some()))
                }
                None => (names.contains(simple) || scala_widens(ty, simple), false),
            };
            // `Seq` has a `length` of its own, whatever a class its values
            // convert to declares.
            let own = e.converted
                && theirs.is_none()
                && cgg_core::stdlib::stdlib_names("scala")
                    .is_some_and(|n| n.contains(r.name.as_str()));
            if own {
                continue;
            }
            if applies {
                out.taken.push(e.id);
            } else if known && !may && (closed || of.is_some()) {
                out.refused.push(e.id);
            }
        }
        Some(out)
    }

    /// Whether an extension of the tree adds `member` to `ty`.
    pub(crate) fn scala_extends(&self, file: FileId, ty: &str, member: &str) -> bool {
        let r = RefRecord {
            name: member.to_string(),
            receiver_hint: ty.to_string(),
            ..Default::default()
        };
        self.scala_extensions_for(file, &r)
            .is_some_and(|on| !on.taken.is_empty())
    }

    /// `chain` from its first type on, where the names before that are the
    /// type's package (`p.Config.db` is `Config.db`).
    pub(crate) fn scala_without_package<'s>(
        &self,
        file: FileId,
        chain: &'s str,
    ) -> Option<&'s str> {
        let at = chain
            .split('.')
            .take_while(|s| !s.starts_with(char::is_uppercase))
            .map(|s| s.len() + 1)
            .sum::<usize>();
        let rest = chain.get(at..).filter(|r| r.contains('.'))?;
        let ty = rest.split(['.', '(']).next()?;
        let package = &chain[..at.checked_sub(1)?];
        let here = self.scala_file_types.get(&file).and_then(|v| v.first());
        let own = here.map_or("", |&i| self.scala_types[i].package);
        // A package is named in full, or from one around the file's own.
        std::iter::successors(Some(own), |p| {
            (!p.is_empty()).then(|| p.rsplit_once('.').map_or("", |(a, _)| a))
        })
        .any(|around| {
            let dot = if around.is_empty() { "" } else { "." };
            self.scala_by_fqn
                .contains_key(&format!("{around}{dot}{package}.{ty}"))
        })
        .then_some(rest)
    }

    /// The class / trait `written` denotes in `file`, outside any type.
    fn scala_class_seen_from(&self, file: FileId, written: &str) -> Option<ScalaTypes> {
        let package = self
            .scala_file_types
            .get(&file)
            .and_then(|v| v.first())
            .map_or("", |&i| self.scala_types[i].package);
        self.scala_class(file, package, written)
    }

    /// The Scala type `ty`, as `file` writes it, by a name that says which it
    /// is in every file: its full path where the tree declares several of its
    /// name, `None` where what `file` sees does not tell them apart. `within`:
    /// the path in the file of the type that writes it.
    pub(crate) fn scala_type_path(
        &self,
        file: FileId,
        within: &str,
        ty: &str,
    ) -> Option<String> {
        let named = self
            .scala_by_name
            .get(crate::member_types::last_segment(ty));
        let fqn = |&i: &usize| (self.scala_types[i].package, self.scala_types[i].path);
        let mut classes = named
            .into_iter()
            .flatten()
            .filter(|&&i| !matches!(self.scala_types[i].kind, "object" | "anon"))
            .map(fqn);
        let first = classes.next();
        if classes.all(|c| Some(c) == first) {
            return Some(ty.to_string());
        }
        // One a type around the place declares, the innermost first.
        let within = within.replace("::", ".");
        let here = self.scala_file_types.get(&file);
        let around = here
            .into_iter()
            .flatten()
            .filter(|&&i| !matches!(self.scala_types[i].kind, "object" | "anon"))
            .filter_map(|&i| {
                let path = self.scala_types[i].path;
                let owner = path.strip_suffix(ty)?.strip_suffix('.')?;
                let rest = within.strip_prefix(owner)?;
                (rest.is_empty() || rest.starts_with('.')).then_some((owner.len(), i))
            })
            .max();
        let (types, by_name) = match around {
            Some((_, i)) => (vec![i], false),
            None => self.scala_class_seen_from(file, ty)?,
        };
        let (package, path) = types.first().map(fqn)?;
        (!by_name && types.iter().all(|t| fqn(t) == (package, path))).then(|| {
            let dot = if package.is_empty() { "" } else { "." };
            format!("{package}{dot}{path}")
        })
    }

    /// The type of the full path `fqn` ([`Self::scala_type_path`]) by its simple
    /// name, where that says the same class in `file`.
    pub(crate) fn scala_name_in(&self, file: FileId, fqn: String) -> String {
        if !fqn.contains('.') {
            return fqn;
        }
        let name = crate::member_types::last_segment(&fqn);
        let same =
            self.scala_class_seen_from(file, name)
                .is_some_and(|(types, by_name)| {
                    let mut all = types.iter().map(|&i| &self.scala_types[i]);
                    !by_name
                        && all.all(|t| {
                            fqn.strip_suffix(t.path)
                                .is_some_and(|p| p.trim_end_matches('.') == t.package)
                        })
                });
        if same { name.to_string() } else { fqn }
    }

    /// Whether the Scala class of the full path `fqn`, or one it derives from,
    /// declares `member`.
    pub(crate) fn scala_class_has(&self, fqn: &str, member: &str) -> bool {
        let mut todo = self.scala_by_fqn.get(fqn).cloned().unwrap_or_default();
        todo.retain(|&i| self.scala_types[i].kind != "object");
        let mut seen = HashSet::new();
        while let Some(i) = todo.pop() {
            if seen.len() > 64 || !seen.insert(i) {
                continue;
            }
            if self
                .scala_members
                .get(&i)
                .is_some_and(|m| m.contains_key(member))
            {
                return true;
            }
            let bases = self
                .scala_bases(i)
                .iter()
                .take(self.scala_types[i].bases.len());
            todo.extend(bases.flatten().flat_map(|(types, _)| types));
        }
        false
    }

    /// Where the Scala classes that `ty` names in `file` are written.
    pub(crate) fn scala_class_places(
        &self,
        file: FileId,
        ty: &str,
    ) -> Option<Vec<(FileId, (u32, u32))>> {
        let (types, _) = self.scala_class_seen_from(file, ty)?;
        let at = |i: usize| (self.scala_types[i].file, self.scala_types[i].span);
        Some(types.into_iter().map(at).collect())
    }

    /// The class / trait a base name written in type `of` denotes:
    /// a type of the same file, an import (exact, then resolved against
    /// the file's wildcard imports and package — Scala imports may be
    /// relative), the type's package, a wildcard import; ambiguity is
    /// `None`. Only when none of those names a type in the tree, the one
    /// type of that simple name, flagged as a by-name fallback.
    /// What each base of the type, then each of its self-types, names.
    fn scala_bases(&self, of: usize) -> &[Option<ScalaTypes>] {
        self.scala_bases[of].get_or_init(|| {
            let t = &self.scala_types[of];
            let written = t.bases.iter().chain(t.self_types);
            written.map(|b| self.scala_base(of, b)).collect()
        })
    }

    fn scala_base(&self, of: usize, written: &str) -> Option<ScalaTypes> {
        let t = &self.scala_types[of];
        self.scala_class(t.file, t.package, written)
    }

    /// [`Self::scala_base`], for a name written in `file` under `package`.
    fn scala_class(
        &self,
        file: FileId,
        package: &str,
        written: &str,
    ) -> Option<ScalaTypes> {
        let name: String = written
            .split(['[', '('])
            .next()
            .unwrap_or(written)
            .split_whitespace()
            .collect();
        if name.is_empty() {
            return None;
        }
        let classes = |fqn: &str| -> Vec<usize> {
            self.scala_by_fqn
                .get(fqn)
                .map(|v| {
                    v.iter()
                        .copied()
                        .filter(|&i| self.scala_types[i].kind != "object")
                        .collect()
                })
                .unwrap_or_default()
        };
        let empty = ScalaImports::default();
        let im = self.scala_imports.get(&file).unwrap_or(&empty);
        let (head, rest) = match name.split_once('.') {
            Some((h, r)) => (h, Some(r)),
            None => (name.as_str(), None),
        };
        let with_rest = |p: &str| match rest {
            Some(r) => format!("{p}.{r}"),
            None => p.to_string(),
        };
        // The same file: a type it declares by this simple path.
        if rest.is_none() {
            let local: Vec<usize> = self
                .scala_named_in(file, head)
                .iter()
                .copied()
                .filter(|&i| self.scala_is_class(i))
                .collect();
            if local.len() == 1 {
                return Some((local, false));
            }
        }
        // Candidate prefixes, in order of precedence.
        let mut tries: Vec<Vec<String>> = Vec::new();
        if let Some(target) = im.exact.get(head) {
            let mut v = vec![with_rest(target)];
            for w in &im.wild {
                v.push(format!("{w}.{}", with_rest(target)));
            }
            if !package.is_empty() {
                v.push(format!("{package}.{}", with_rest(target)));
            }
            tries.push(v);
        }
        if !package.is_empty() {
            tries.push(vec![format!("{package}.{name}")]);
        }
        tries.push(im.wild.iter().map(|w| format!("{w}.{name}")).collect());
        if rest.is_some() {
            tries.push(vec![name.clone()]);
        }
        for group in tries {
            let mut found: Vec<usize> = Vec::new();
            let mut fqns = 0;
            for fqn in &group {
                let c = classes(fqn);
                if !c.is_empty() {
                    fqns += 1;
                    found.extend(c);
                }
            }
            match fqns {
                0 => {}
                1 => return Some((found, false)),
                _ => return None,
            }
        }
        let last = name.rsplit('.').next().unwrap_or(&name);
        let by_name: Vec<usize> = self
            .scala_by_name
            .get(last)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&i| self.scala_types[i].kind != "object")
            // `import q.Foo` names no other package's `Foo`.
            .filter(|&i| {
                let t = &self.scala_types[i];
                im.exact.get(head).is_none_or(|target| {
                    format!(".{}.{}", t.package, t.path)
                        .ends_with(&format!(".{}", with_rest(target)))
                })
            })
            .collect();
        let mut fqns: Vec<(&str, &str)> = by_name
            .iter()
            .map(|&i| (self.scala_types[i].package, self.scala_types[i].path))
            .collect();
        fqns.sort();
        fqns.dedup();
        (fqns.len() == 1).then_some((by_name, true))
    }

    /// A Scala bare call (`withTable(…)`, `this.m(…)`): the member of the
    /// innermost type around the site, else of its bases — each resolved
    /// through the declaring file's imports and package, never by simple
    /// name alone (`QueryTest` is the imported `org.x.sql.QueryTest`, not
    /// a same-named class in another package) — else of the enclosing
    /// types. A companion object's members are not the class's. `None`
    /// when no type around the site, or none on its chain, declares it.
    pub(crate) fn resolve_scala_bare(
        &self,
        file: FileId,
        r: &RefRecord,
        fits: &dyn Fn(&[CallableId]) -> bool,
    ) -> Option<Scoped> {
        let mut around = self.scala_holding(file, r.site_byte);
        around.sort_by_key(|&i| {
            let (s, e) = self.scala_types[i].span;
            (e - s, s)
        });
        for t in around {
            if let Some((cids, guessed)) = self
                .scala_member_fitting(t, &r.name, fits)
                .or_else(|| self.scala_member(t, &r.name))
            {
                return Some(Scoped::Bound {
                    certain: !guessed && cids.len() == 1,
                    cids,
                });
            }
        }
        // Not a member: a name an explicit import brings in from outside
        // the tree (`import org.json4s.JsonMethods.{render}`) is the
        // dependency's.
        let im = self.scala_imports.get(&file)?.at(r.site_byte);
        let target = im.exact.get(&r.name)?;
        let (owner, _) = target.rsplit_once('.')?;
        let first = self.scala_file_types.get(&file).and_then(|v| v.first());
        let pkg = first.map_or("", |&i| self.scala_types[i].package);
        let in_tree = |p: &str| {
            self.scala_packages.contains(p) || self.scala_by_fqn.contains_key(p)
        };
        let mut bases: Vec<String> = vec![String::new()];
        let mut cur = pkg;
        while !cur.is_empty() {
            bases.push(cur.to_string());
            cur = cur.rsplit_once('.').map_or("", |(a, _)| a);
        }
        bases.extend(im.wild.iter().cloned());
        let known = bases.iter().any(|b| {
            let full = if b.is_empty() {
                owner.to_string()
            } else {
                format!("{b}.{owner}")
            };
            in_tree(&full)
        });
        (!known).then(|| Scoped::External(target.clone()))
    }

    /// Scala: whether the innermost named type around `site` in `file`
    /// and the one around `def_start` in `def_file` are a class (or
    /// trait) and its companion object: the same path, one an object and
    /// the other not. Neither sees the other's members unqualified, unless
    /// `file` imports them (`import Circle._`, `import Circle.unit`).
    pub(crate) fn scala_companion_apart(
        &self,
        file: FileId,
        site: u32,
        def_file: FileId,
        def_start: u32,
    ) -> bool {
        let innermost = |f: FileId, b: u32| {
            self.scala_holding(f, b)
                .into_iter()
                .map(|i| &self.scala_types[i])
                .filter(|t| {
                    !t.path.is_empty()
                        && matches!(t.kind, "class" | "trait" | "object" | "enum")
                })
                .min_by_key(|t| t.span.1 - t.span.0)
        };
        let (Some(a), Some(b)) = (innermost(file, site), innermost(def_file, def_start))
        else {
            return false;
        };
        if a.path != b.path
            || a.package != b.package
            || (a.file == b.file && a.span == b.span)
            || (a.kind == "object") == (b.kind == "object")
        {
            return false;
        }
        let last = a.path.rsplit('.').next().unwrap_or(a.path);
        // `object R extends R` (a companion inheriting its trait): the
        // trait's members are the object's own.
        let extends_other = |t: &ScalaType<'_>| {
            t.bases.iter().any(|base| {
                let base = base.split('[').next().unwrap_or(base).trim();
                base.rsplit('.').next() == Some(last)
            })
        };
        if extends_other(a) || extends_other(b) {
            return false;
        }
        let imported = self.scala_imports.get(&file).is_some_and(|im| {
            let im = im.at(site);
            let names = |p: &str| p.split('.').any(|s| s == last);
            im.wild.iter().any(|w| names(w)) || im.exact.values().any(|v| names(v))
        });
        !imported
    }

    /// Scala: the files declaring a type of fully qualified name `fqn`,
    /// `None` when the tree declares none.
    pub(crate) fn scala_type_files(&self, fqn: &str) -> Option<Vec<FileId>> {
        let v = self.scala_by_fqn.get(fqn)?;
        Some(v.iter().map(|&i| self.scala_types[i].file).collect())
    }

    /// A Scala call through a type or object an explicit import names
    /// (`import p.Util` … `Util.f()`, or a receiver typed `Util`): the
    /// member of that type, up its bases — never a same-named type of
    /// another package. A relative import (`import sub.Util` inside
    /// `package a`) is read against the wildcard imports and the file's
    /// package, as [`Self::scala_base`] reads bases. `External` when
    /// neither the imported path nor its package is in the tree; `None`
    /// when no explicit import binds the receiver's head, the calling
    /// file declares a type of that name itself, or the import's package
    /// is in the tree but names no type of it (the old reading).
    pub(crate) fn resolve_scala_receiver(
        &self,
        file: FileId,
        r: &RefRecord,
    ) -> Option<Scoped> {
        let rh = r.receiver_hint.trim();
        if rh.is_empty() || rh == "this" || rh == "super" || rh.contains("::") {
            return None;
        }
        let (head, rest) = match rh.split_once('.') {
            Some((h, r)) => (h, Some(r)),
            None => (rh, None),
        };
        // Most receivers name no import: settle that without building the
        // scoped view (`at` copies the file's table when a block or body
        // import is around the site).
        let table = self.scala_imports.get(&file)?;
        if !table.exact.contains_key(head)
            && !table
                .scoped
                .iter()
                .any(|(_, i)| i.alias == head || i.path.contains(head))
        {
            return self.scala_package_member(file, r, rh);
        }
        let im = table.at(r.site_byte);
        let Some(target) = im.exact.get(head) else {
            return self.scala_package_member(file, r, rh);
        };
        let here: &[usize] = self.scala_file_types.get(&file).map_or(&[], Vec::as_slice);
        if !self.scala_named_in(file, head).is_empty() {
            return None;
        }
        let pkg = here.first().map_or("", |&i| self.scala_types[i].package);
        let with_rest = |p: &str| match rest {
            Some(r) => format!("{p}.{r}"),
            None => p.to_string(),
        };
        let mut tries: Vec<String> = vec![with_rest(target)];
        tries.extend(im.wild.iter().map(|w| format!("{w}.{}", with_rest(target))));
        if !pkg.is_empty() {
            tries.push(format!("{pkg}.{}", with_rest(target)));
        }
        let Some(types) = tries.iter().find_map(|fqn| self.scala_by_fqn.get(fqn)) else {
            let owner = target.rsplit_once('.').map_or("", |(o, _)| o);
            let known = self.scala_packages.contains(owner)
                || self.scala_by_fqn.contains_key(owner)
                || tries.iter().any(|t| {
                    t.rsplit_once('.')
                        .is_some_and(|(o, _)| self.scala_packages.contains(o))
                });
            return (!known && !owner.is_empty())
                .then(|| Scoped::External(target.clone()));
        };
        // A receiver typed from a value is the class; one written as a
        // name is the object (a companion's members are not the class's).
        let want_object = !r.typed_receiver && !r.retyped_receiver;
        // `new KK()` with `import a.{K => KK}` constructs a `K`.
        let name = if r.name == rh {
            target.rsplit('.').next().unwrap_or(target)
        } else {
            &r.name
        };
        let mut preferred: Vec<CallableId> = Vec::new();
        let mut other: Vec<CallableId> = Vec::new();
        let mut guessed = false;
        let mut pguessed = false;
        // Types of the chosen kind that declare the member: two copies of
        // one fully qualified type (a source tree per Scala version) are
        // a guess between them; a companion of the other kind is not.
        let (mut ptypes, mut otypes) = (0usize, 0usize);
        for &t in types {
            let Some((cids, g)) = self.scala_member(t, name) else {
                continue;
            };
            let is_object = self.scala_types[t].kind == "object";
            let (into, flag, count) = if is_object == want_object {
                (&mut preferred, &mut pguessed, &mut ptypes)
            } else {
                (&mut other, &mut guessed, &mut otypes)
            };
            *flag |= g;
            *count += 1;
            for c in cids {
                if !into.contains(&c) {
                    into.push(c);
                }
            }
        }
        let (cids, guessed, owners) = if preferred.is_empty() {
            (other, guessed, otypes)
        } else {
            (preferred, pguessed, ptypes)
        };
        if cids.is_empty() {
            // The imported type is the tree's and declares no such member
            // up its in-tree chain: inherited from outside, never another
            // package's same-named type.
            return Some(Scoped::External(target.clone()));
        }
        Some(Scoped::Bound {
            // One type: its overloads of the name are one callee, which
            // the caller narrows by arity.
            certain: !guessed && owners == 1,
            cids,
        })
    }

    /// A member called through `name`, a type the calling file declares at
    /// its top or names by its full path, else one of a package it
    /// wildcard-imports, else one of its own package: visible without an
    /// import of its own, so a type of the name in any other package is not
    /// meant. `None` where the file does
    /// not write the name itself (a type read off another file's
    /// declaration may be any package's), where it nests a type of the name
    /// or two wildcard imports bring one, or where the type has no such
    /// member.
    fn scala_package_member(
        &self,
        file: FileId,
        r: &RefRecord,
        name: &str,
    ) -> Option<Scoped> {
        // `a.b.Foo` written in full names its type itself.
        let in_full = name.contains('.');
        if !in_full && !self.scala_written.get(&file)?.contains(name) {
            // The type of a value another file declares: the one class of
            // the name, up its own bases.
            let classes = self.scala_by_name.get(name)?.iter().copied();
            let mut classes = classes.filter(|&t| self.scala_is_class(t));
            let (one, None) = (classes.next()?, classes.next()) else {
                return None;
            };
            let (cids, guessed) = self.scala_member(one, &r.name)?;
            return (!guessed).then_some(Scoped::Bound {
                cids,
                certain: true,
            });
        }
        let here = self.scala_file_types.get(&file)?;
        let package = self.scala_types[*here.first()?].package;
        let own: Vec<&str> = self
            .scala_named_in(file, name)
            .iter()
            .map(|&i| self.scala_types[i].path)
            .collect();
        let nested = self.scala_nested_at(file, name, r.site_byte);
        let im = self.scala_imports.get(&file)?.at(r.site_byte);
        let typed = |p: &str| self.scala_by_fqn.get(&format!("{p}.{name}"));
        let mut imported: Vec<&str> = im
            .wild
            .iter()
            .map(String::as_str)
            .filter(|w| typed(w).is_some())
            .collect();
        imported.sort_unstable();
        imported.dedup();
        let types = match imported.as_slice() {
            _ if in_full => self.scala_by_fqn.get(name)?,
            _ if !nested.is_empty() => &nested,
            // Its own, declared at the top of the file, is meant anywhere.
            _ if own.iter().any(|p| *p != name) => return None,
            [] => typed(package)?,
            _ if !own.is_empty() => typed(package)?,
            [one] => typed(one)?,
            _ => return None,
        };
        let want_object = !r.typed_receiver && !r.retyped_receiver;
        let kinds = [want_object, !want_object];
        kinds.into_iter().find_map(|object| {
            let found: Vec<(Vec<CallableId>, bool)> = types
                .iter()
                .filter(|&&t| (self.scala_types[t].kind == "object") == object)
                .filter_map(|&t| self.scala_member(t, &r.name))
                .collect();
            // Copies of one type: which is meant is judged by distance.
            match found.as_slice() {
                [(cids, false)] => Some(Scoped::Bound {
                    cids: cids.clone(),
                    certain: true,
                }),
                _ => None,
            }
        })
    }

    fn scala_is_class(&self, t: usize) -> bool {
        !matches!(self.scala_types[t].kind, "object" | "anon")
    }

    /// The types of `file` whose span holds `at`, in source order.
    fn scala_holding(&self, file: FileId, at: u32) -> Vec<usize> {
        let (Some(here), Some(bodies)) = (
            self.scala_file_types.get(&file),
            self.scala_bodies.get(&file),
        ) else {
            return Vec::new();
        };
        let around = bodies.holding(at).into_iter();
        around.map(|n| here[n as usize]).collect()
    }

    /// The named types of `file` with this simple name, in source order.
    fn scala_named_in(&self, file: FileId, name: &str) -> &[usize] {
        let named = self.scala_named_here.get(&file).and_then(|m| m.get(name));
        named.map_or(&[], Vec::as_slice)
    }

    /// The types around `site` in `file`, innermost first.
    fn scala_around(&self, file: FileId, site: u32) -> Vec<usize> {
        let span = |i: &usize| self.scala_types[*i].span;
        let mut around = self.scala_holding(file, site);
        around.sort_by_key(|i| (span(i).1 - span(i).0, span(i).0));
        around
    }

    /// The types `t` derives from in the order Scala looks a member up in
    /// (its linearization, `t` first), and whether every base on the way
    /// was placed by where it is written.
    fn scala_line(
        &self,
        t: usize,
        seen: &mut HashMap<usize, (Vec<usize>, bool)>,
    ) -> (Vec<usize>, bool) {
        if let Some(line) = seen.get(&t) {
            return line.clone();
        }
        // A class among its own bases (a guessed one) ends there.
        seen.insert(t, (vec![t], true));
        let (mut line, mut sure): (Vec<usize>, bool) = (Vec::new(), true);
        let written = self.scala_types[t].bases.len();
        for b in &self.scala_bases(t)[..written] {
            // One outside the tree may declare any member.
            let Some((types, guessed)) = b else {
                sure = false;
                continue;
            };
            sure &= !guessed && types.len() == 1;
            for &b in types {
                let (mut above, s) = self.scala_line(b, seen);
                sure &= s;
                above.retain(|x| *x != t && !line.contains(x));
                above.append(&mut line);
                line = above;
            }
        }
        line.insert(0, t);
        seen.insert(t, (line.clone(), sure));
        (line, sure)
    }

    /// The types above `t` declaring `name`, in [`Self::scala_line`]'s order.
    fn scala_declaring_above(&self, t: usize, name: &str) -> (Vec<usize>, bool) {
        let read = || self.scala_line(t, &mut HashMap::new());
        let (line, sure) = self.scala_lines[t].get_or_init(read);
        let declares = |b: &usize| {
            let members = self.scala_members.get(b);
            *b != t && members.is_some_and(|m| m.contains_key(name))
        };
        (line.iter().copied().filter(declares).collect(), *sure)
    }

    /// Whether at most one type above the one around `site` declares
    /// `name`: which of several an inherited call reaches is not claimed. A
    /// companion object is no base.
    pub(crate) fn scala_one_inherited(
        &self,
        file: FileId,
        site: u32,
        name: &str,
    ) -> bool {
        self.scala_around(file, site)
            .into_iter()
            .map(|t| self.scala_declaring_above(t, name).0.len())
            .find(|&n| n > 0)
            .is_none_or(|n| n == 1)
    }

    /// `super.m()`: the member of the type nearest above the one around the
    /// call. In a trait, what is above depends on the class it is mixed
    /// into. A base's constructor (`extends Base(x)`) is that base's alone.
    pub(crate) fn resolve_scala_super(
        &self,
        file: FileId,
        r: &RefRecord,
    ) -> Option<Scoped> {
        let t = *self.scala_around(file, r.site_byte).first()?;
        let (above, sure) = self.scala_declaring_above(t, &r.name);
        let cids = self
            .scala_members
            .get(above.first()?)?
            .get(r.name.as_str())?;
        Some(Scoped::Bound {
            cids: cids.clone(),
            certain: sure && above.len() == 1 && self.scala_types[t].kind != "trait",
        })
    }

    /// The types of `file` that are named `name` and nested in
    /// a type around `site`: those of the innermost one (`Optimize` of the
    /// suite the call is in, not of the next suite).
    fn scala_nested_at(&self, file: FileId, name: &str, site: u32) -> Vec<usize> {
        let spans = |i: usize| self.scala_types[i].span;
        let holds = |(a, b): (u32, u32), at: u32| a <= at && at < b;
        let mut best: Vec<usize> = Vec::new();
        let mut inner = u32::MAX;
        for &i in self.scala_named_in(file, name) {
            let t = &self.scala_types[i];
            if !t.path.contains('.') {
                continue;
            }
            let around = self
                .scala_holding(file, t.span.0)
                .into_iter()
                .filter(|&o| o != i && !self.scala_types[o].path.is_empty())
                .map(spans)
                .filter(|&s| s.1 >= t.span.1)
                .min_by_key(|s| s.1 - s.0);
            let Some(around) = around.filter(|&s| holds(s, site)) else {
                continue;
            };
            let width = around.1 - around.0;
            if width < inner {
                (inner, best) = (width, Vec::new());
            }
            if width == inner {
                best.push(i);
            }
        }
        best
    }

    /// `name` declared in type `t` or up its bases (breadth-first, depth
    /// 8): the callables, and whether a base was found only by name.
    fn scala_member(&self, t: usize, name: &str) -> Option<(Vec<CallableId>, bool)> {
        self.scala_member_fitting(t, name, &|_| true)
    }

    /// [`Self::scala_member`], passing over a type whose members of the
    /// name `fits` rejects (none can take the call's argument count) to
    /// its bases: Scala resolves an overload among the members a class
    /// declares and inherits.
    fn scala_member_fitting(
        &self,
        t: usize,
        name: &str,
        fits: &dyn Fn(&[CallableId]) -> bool,
    ) -> Option<(Vec<CallableId>, bool)> {
        let mut seen: HashSet<usize> = HashSet::new();
        let mut frontier: Vec<(usize, bool)> = vec![(t, false)];
        for _ in 0..8 {
            let mut found: Vec<CallableId> = Vec::new();
            let mut guessed = false;
            let mut next: Vec<(usize, bool)> = Vec::new();
            for (u, g) in frontier {
                if !seen.insert(u) {
                    continue;
                }
                if let Some(cids) = self.scala_members.get(&u).and_then(|m| m.get(name))
                    && fits(cids)
                {
                    for c in cids {
                        if !found.contains(c) {
                            found.push(*c);
                        }
                    }
                    guessed |= g;
                    continue;
                }
                for (ts, by_name) in self.scala_bases(u).iter().flatten() {
                    next.extend(ts.iter().map(|&x| (x, g || *by_name)));
                }
            }
            if !found.is_empty() {
                return Some((found, guessed));
            }
            if next.is_empty() {
                return None;
            }
            frontier = next;
        }
        None
    }

    fn build_elixir(&mut self, graph: &Graph, facts: &[FileFacts]) {
        if !facts.iter().any(|f| f.language == "elixir") {
            return;
        }
        let mut ids: Vec<&cgg_core::graph::CallableNode> = graph
            .callables
            .values()
            .filter(|c| c.language == "elixir" || c.language == "erlang")
            .collect();
        ids.sort_by_key(|c| (c.file, c.start_byte, c.id));
        let mut outer: Vec<(FileId, u32)> = Vec::new();
        for c in ids {
            if c.language == "erlang" {
                if let Some((m, f)) = c.qualified_name.split_once(':') {
                    self.erl_modules.insert(m.to_string());
                    self.erl_funcs
                        .entry((m.to_string(), f.to_string()))
                        .or_default()
                        .push(c.id);
                }
                continue;
            }
            // Written inside another definition: quoted code, which is a
            // function of the module that expands it.
            outer.retain(|(file, end)| *file == c.file && c.start_byte < *end);
            let quoted = !outer.is_empty();
            outer.push((c.file, c.end_byte));
            if let Some((owner, name)) = c.qualified_name.rsplit_once("::") {
                let f = ExFunc {
                    id: c.id,
                    params: crate::intra_file::clause_params(
                        &c.signature_hint,
                        &c.simple_name,
                    ),
                    private: cgg_lang::plugins::elixir::is_private(&c.signature_hint),
                    quoted,
                };
                self.ex_names
                    .entry(name.to_string())
                    .or_default()
                    .entry(owner.replace("::", "."))
                    .or_default()
                    .push(f);
            }
        }
        for f in facts.iter().filter(|f| f.language == "elixir") {
            let mut brought: Vec<ExImport> = Vec::new();
            for imp in &f.imports {
                match imp.kind.as_str() {
                    "elixir-module" => {
                        self.ex_modules.insert(imp.path.clone());
                        self.ex_scopes.insert(imp.alias.clone());
                    }
                    "alias" if !imp.alias.is_empty() => {
                        self.ex_aliases
                            .entry(f.file)
                            .or_default()
                            .entry(imp.alias.clone())
                            .or_default()
                            .push((imp.scope, imp.path.clone()));
                    }
                    "import" => brought.push(ExImport {
                        from: imp.site_byte,
                        scope: imp.scope,
                        module: imp.path.clone(),
                        list: f
                            .import_lists
                            .iter()
                            .find(|l| l.site_byte == imp.site_byte && l.path == imp.path)
                            .cloned(),
                        used: false,
                    }),
                    "use" => {
                        brought.push(ExImport {
                            from: imp.site_byte,
                            scope: imp.scope,
                            module: imp.path.clone(),
                            list: None,
                            used: true,
                        });
                        if let Some(m) =
                            cgg_lang::plugins::elixir::enclosing_module(&f.imports, imp)
                        {
                            self.ex_uses
                                .entry(m.replace("::", "."))
                                .or_default()
                                .push(imp.path.clone());
                        }
                    }
                    _ => {}
                }
            }
            if !brought.is_empty() {
                self.ex_imports.insert(f.file, brought);
            }
        }
    }

    /// The function `name`/`arity` that the macros of the modules `module`
    /// `use`s write into it.
    fn elixir_generated(
        &self,
        module: &str,
        name: &str,
        arity: Option<u32>,
    ) -> Vec<CallableId> {
        let Some(uses) = self.ex_uses.get(module) else {
            return Vec::new();
        };
        let Some(named) = self.ex_names.get(name) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for f in uses.iter().filter_map(|m| named.get(m)).flatten() {
            if f.quoted && f.takes(arity) && !found.contains(&f.id) {
                found.push(f.id);
            }
        }
        found
    }

    /// A bare Elixir call (or `&f/1`): a function of a module an `import` in
    /// scope brings in, as its `only:`/`except:` allows and never a private
    /// one, or one a `use`d module's macro writes into this module. Several
    /// modules answering is a guess. The calling module's own functions are
    /// the intra-file step's.
    ///
    /// `None` when nothing here decides: no calling module, code in a
    /// `quote`, or a name the module itself defines.
    pub(crate) fn resolve_elixir_bare(
        &self,
        caller_file: FileId,
        caller_qn: Option<&str>,
        r: &RefRecord,
    ) -> Option<Scoped> {
        if !r.receiver_hint.is_empty() || r.dot_call || r.loose_self {
            return None;
        }
        let (own, _) = caller_qn?.rsplit_once("::")?;
        // No Elixir function of the tree has the name.
        let Some(named) = self.ex_names.get(&r.name) else {
            return Some(Scoped::Ambiguous);
        };
        if named
            .get(own.replace("::", ".").as_str())
            .into_iter()
            .flatten()
            .any(|f| f.takes(r.arity))
        {
            return None;
        }
        // A template is compiled into the module it imports first, whose
        // private functions it may call.
        let template = own.starts_with(cgg_core::EEX_CLASS_PREFIX);
        let mut modules: Vec<&str> = Vec::new();
        let mut cids: Vec<CallableId> = Vec::new();
        for i in self.ex_imports.get(&caller_file).into_iter().flatten() {
            let in_effect = i.from <= r.site_byte
                && i.scope
                    .is_none_or(|(s, e)| s <= r.site_byte && r.site_byte < e);
            let Some(funcs) = in_effect.then(|| named.get(&i.module)).flatten() else {
                continue;
            };
            if i.list
                .as_ref()
                .is_some_and(|l| !elixir_list_admits(l, &r.name, r.arity))
            {
                continue;
            }
            for f in funcs.iter().filter(|f| f.takes(r.arity)) {
                let brings = if i.used {
                    f.quoted
                } else {
                    template || !f.private
                };
                if brings && !cids.contains(&f.id) {
                    cids.push(f.id);
                    if !modules.contains(&i.module.as_str()) {
                        modules.push(&i.module);
                    }
                }
            }
        }
        Some(if cids.is_empty() {
            Scoped::Ambiguous
        } else {
            Scoped::Bound {
                certain: modules.len() == 1,
                cids,
            }
        })
    }

    /// F#: every module function and type member by name, the modules each
    /// file's `open`s, namespaces and `[<AutoOpen>]` modules bring in, and
    /// its module abbreviations.
    fn build_fsharp(&mut self, graph: &Graph, facts: &[FileFacts]) {
        if !facts.iter().any(|f| f.language == "fsharp") {
            return;
        }
        let extensions: HashMap<FileId, Vec<(u32, u32)>> = facts
            .iter()
            .map(|f| (f.file, fs_extension_spans(f)))
            .filter(|(_, spans)| !spans.is_empty())
            .collect();
        // A function in another function's body is no module's.
        let nested = crate::cross_file::nested_function_ids(graph);
        for c in graph.callables.values() {
            if c.language != "fsharp" || c.synthetic || nested.contains(&c.id) {
                continue;
            }
            let (path, name) = c
                .qualified_name
                .rsplit_once('.')
                .unwrap_or(("", &c.simple_name));
            let named = self.fs_names.entry(name.to_string()).or_default();
            let at = named.entry(path.to_string()).or_default();
            at.ids.push(c.id);
            at.function = c.kind == cgg_core::graph::CallableKind::Function;
            at.extension |= extensions
                .get(&c.file)
                .is_some_and(|spans| fs_within(spans, c.start_byte, c.end_byte));
            if at.function {
                add_module_path(&mut self.fs_modules, path);
            }
        }
        for v in self.fs_names.values_mut().flat_map(HashMap::values_mut) {
            v.ids.sort_unstable();
        }
        let fsharp = || facts.iter().filter(|f| f.language == "fsharp");
        // Declaring path -> the modules opening it opens too.
        let mut auto: HashMap<&str, Vec<&str>> = HashMap::new();
        for f in fsharp() {
            for p in &f.packages {
                add_module_path(&mut self.fs_modules, p);
            }
            for c in fs_module_containers(f) {
                add_module_path(&mut self.fs_modules, &c.owner);
                if !c
                    .attributes
                    .iter()
                    .any(|a| a == cgg_core::FSHARP_AUTO_OPEN_ATTR)
                {
                    continue;
                }
                let parent = c.owner.rsplit_once('.').map_or("", |(p, _)| p);
                let held = auto.entry(parent).or_default();
                if !held.contains(&c.owner.as_str()) {
                    held.push(&c.owner);
                }
            }
        }
        for held in auto.values_mut() {
            held.sort_unstable();
        }
        // `path` and the `[<AutoOpen>]` modules it holds, at any depth.
        let with_auto = |path: &str| -> Vec<String> {
            let mut out = vec![path.to_string()];
            let mut next = 0;
            while next < out.len() {
                for m in auto.get(out[next].as_str()).into_iter().flatten() {
                    if !out.iter().any(|o| o == m) {
                        out.push(m.to_string());
                    }
                }
                next += 1;
            }
            out
        };
        for f in fsharp() {
            let mut ctx: Vec<FsScope> = Vec::new();
            // What needs no `open`: the root's own `[<AutoOpen>]` modules,
            // then the file's namespaces and modules, outermost first.
            for path in with_auto("").into_iter().skip(1) {
                ctx.push(FsScope::implied(path));
            }
            for p in &f.packages {
                let ends = p.match_indices('.').map(|(i, _)| i).chain([p.len()]);
                for path in ends.flat_map(|e| with_auto(&p[..e])) {
                    if !ctx.iter().any(|c| c.path == path) {
                        ctx.push(FsScope::implied(path));
                    }
                }
            }
            for i in f.imports.iter().filter(|i| i.kind == "module-abbrev") {
                self.fs_abbrevs.insert(
                    (f.file, i.alias.trim().to_string()),
                    i.path.trim().to_string(),
                );
            }
            // Its `open`s and nested modules in order, an `open` read whole
            // or relative to what is in scope where it is written.
            // Where, its span, and the path an `open` writes or a module has.
            type Brings<'a> = (u32, Option<(u32, u32)>, Option<&'a str>, &'a str);
            let mut brings: Vec<Brings<'_>> = f
                .imports
                .iter()
                .filter(|i| i.kind == "open")
                .map(|i| {
                    let written = i.path.trim().trim_start_matches("global.");
                    (i.site_byte, i.scope, Some(written), "")
                })
                .chain(fs_module_containers(f).map(|c| {
                    let span = (c.start_byte, c.end_byte);
                    (c.start_byte, Some(span), None, c.owner.as_str())
                }))
                .collect();
            brings.sort_by_key(|b| b.0);
            for (at, scope, open, module) in brings {
                let mut found: Vec<String> = Vec::new();
                match open {
                    Some("") => continue,
                    None => found.push(module.to_string()),
                    Some(written) => {
                        let written = self.fs_expand_abbrev(f.file, written);
                        found.extend(
                            ctx.iter()
                                .filter(|c| c.at(at))
                                .map(|c| format!("{}.{written}", c.path))
                                .filter(|p| self.fs_modules.contains(p)),
                        );
                        if self.fs_modules.contains(written.as_ref()) || found.is_empty()
                        {
                            found.push(written.into_owned());
                        }
                    }
                }
                for path in found.iter().flat_map(|p| with_auto(p)) {
                    let scope = FsScope {
                        opened: Some(at),
                        scope,
                        path,
                    };
                    if !ctx.contains(&scope) {
                        ctx.push(scope);
                    }
                }
            }
            self.fs_contexts.insert(f.file, ctx);
        }
    }

    /// An F# path with a module abbreviation heading it (`module L = A.B`,
    /// then `L.C`) read as its target.
    fn fs_expand_abbrev<'p>(
        &self,
        file: FileId,
        path: &'p str,
    ) -> std::borrow::Cow<'p, str> {
        let (head, rest) = path.split_once('.').map_or((path, ""), |(h, t)| (h, t));
        match self.fs_abbrevs.get(&(file, head.to_string())) {
            Some(t) if rest.is_empty() => t.clone().into(),
            Some(t) => format!("{t}.{rest}").into(),
            None => path.into(),
        }
    }

    /// The scopes of `file` in effect at `site`, the last opened first and
    /// what no `open` brings after them, innermost first.
    fn fs_scopes_at(
        &self,
        file: FileId,
        site: u32,
    ) -> impl Iterator<Item = &FsScope> + '_ {
        self.fs_contexts
            .get(&file)
            .into_iter()
            .flatten()
            .rev()
            .filter(move |c| c.at(site))
    }

    /// F# `Mod.f` / `A.B.f` (WS34): the function `f` the module path names
    /// — written whole, or relative to one of the file's own namespaces
    /// and modules or its `open`s — and, for a type's static member,
    /// `T.M`. `None` when no in-tree module of that path declares `f`,
    /// which leaves the call to the ordinary steps (a library module such
    /// as `List` or `Seq` stays external). The flags say the answer is
    /// certain, and that it is a member an extension adds.
    pub(crate) fn resolve_fsharp(
        &self,
        caller_file: FileId,
        r: &RefRecord,
    ) -> Option<(Vec<CallableId>, bool, bool)> {
        let rh = r.receiver_hint.trim();
        if rh.is_empty()
            || r.typed_receiver
            || !rh.starts_with(|c: char| c.is_uppercase())
            || !rh.split('.').all(|s| {
                !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
            })
        {
            return None;
        }
        let named = self.fs_names.get(&r.name)?;
        self.fs_through(caller_file, rh, r.site_byte, named)
            .map(|at| {
                (
                    at.ids.clone(),
                    at.ids.len() == 1 && !at.extension,
                    at.extension,
                )
            })
    }

    /// Of the callables of one name, `named`, those the module path `path`
    /// written at `site` in `file` leads to.
    fn fs_through<'n>(
        &self,
        file: FileId,
        path: &str,
        site: u32,
        named: &'n HashMap<String, FsNamed>,
    ) -> Option<&'n FsNamed> {
        // An abbreviation shadows a module of its name.
        let path = self.fs_expand_abbrev(file, path);
        // The nearest scope wins, as F#'s name resolution does; the path
        // written whole is the outermost.
        self.fs_scopes_at(file, site)
            .find_map(|c| named.get(&format!("{}.{path}", c.path)))
            .or_else(|| named.get(path.as_ref()))
    }

    /// A bare F# call the calling file does not answer: the function of the
    /// module opened last before it, `[<AutoOpen>]` modules opened with
    /// what holds them. [`Scoped::Ambiguous`] when the tree's functions of
    /// the name are all in modules not opened there. `None` when nothing
    /// here decides: a name that is also a member, a type or a function of
    /// a file declaring no module. The function the call is written in, not
    /// `rec` or the file would have answered, is no candidate.
    pub(crate) fn resolve_fsharp_bare(
        &self,
        graph: &Graph,
        caller_file: FileId,
        r: &RefRecord,
    ) -> Option<Scoped> {
        if !r.receiver_hint.is_empty() || r.dot_call {
            return None;
        }
        let named = self.fs_names.get(&r.name)?;
        // `let f = M.f` of this file.
        if let Some(target) = self.fs_abbrevs.get(&(caller_file, r.name.clone()))
            && let Some((path, name)) = target.rsplit_once('.')
            && name == r.name
            && let Some(at) = self.fs_through(caller_file, path, r.site_byte, named)
        {
            return Some(Scoped::Bound {
                certain: at.ids.len() == 1,
                cids: at.ids.clone(),
            });
        }
        let mut from: Option<Option<u32>> = None;
        let mut cids: Vec<CallableId> = Vec::new();
        for c in self.fs_scopes_at(caller_file, r.site_byte) {
            // What one `open` brings is one scope.
            if from.is_some_and(|at| at != c.opened) {
                break;
            }
            if let Some(at) = named.get(&c.path).filter(|at| at.function) {
                let around = |id: &CallableId| {
                    graph.callables.get(id).is_some_and(|n| {
                        n.file == caller_file
                            && n.start_byte <= r.site_byte
                            && r.site_byte < n.end_byte
                    })
                };
                if at.ids.iter().all(around) {
                    continue;
                }
                from = Some(c.opened);
                for id in at.ids.iter().filter(|id| !around(id)) {
                    if !cids.contains(id) {
                        cids.push(*id);
                    }
                }
                // Of the scopes no `open` brings, the innermost wins.
                if c.opened.is_none() {
                    break;
                }
            }
        }
        if !cids.is_empty() {
            return Some(Scoped::Bound {
                certain: cids.len() == 1,
                cids,
            });
        }
        named
            .iter()
            .all(|(path, at)| at.function && !path.is_empty())
            .then_some(Scoped::Ambiguous)
    }

    /// An Elixir call written through a module (`Mod.f()`, `&Mod.f/1`,
    /// `__MODULE__.f()`, `:ets.new()`): the `f` of the module the receiver
    /// names — through the file's `alias`es, else a module nested in the
    /// caller's (which Elixir aliases automatically), else the name as
    /// written. Never another module's `f`. A module the tree does not
    /// define is external; one that defines no `f` is refused, unless it
    /// `use`s a dependency (whose macros may have generated it). `None`
    /// when the receiver is not a module path.
    pub(crate) fn resolve_elixir(
        &self,
        caller_file: FileId,
        caller_qn: Option<&str>,
        r: &RefRecord,
    ) -> Option<Scoped> {
        let own = caller_qn
            .and_then(|q| q.rsplit_once("::"))
            .map(|(m, _)| m.replace("::", "."));
        if r.context == cgg_lang::plugins::elixir::SUPER_CONTEXT {
            let cids = self.elixir_generated(own.as_deref()?, &r.name, r.arity);
            return Some(if cids.is_empty() {
                Scoped::Ambiguous
            } else {
                Scoped::Bound {
                    cids,
                    certain: true,
                }
            });
        }
        if !r.path_receiver {
            return None;
        }
        let rh = r.receiver_hint.trim();
        if rh.is_empty() {
            return None;
        }
        if let Some(erl) = rh.strip_prefix(':') {
            if let Some(cids) = self.erl_funcs.get(&(erl.to_string(), r.name.clone())) {
                return Some(Scoped::Bound {
                    cids: cids.clone(),
                    certain: true,
                });
            }
            return Some(if self.erl_modules.contains(erl) {
                Scoped::Refused(rh.to_string())
            } else {
                Scoped::External(rh.to_string())
            });
        }
        let (head, rest) = match rh.split_once('.') {
            Some((h, t)) => (h, Some(t)),
            None => (rh, None),
        };
        let with_rest = |base: &str| match rest {
            Some(t) => format!("{base}.{t}"),
            None => base.to_string(),
        };
        let aliased = self
            .ex_aliases
            .get(&caller_file)
            .and_then(|a| a.get(head))
            .and_then(|v| visible_alias(v, r.site_byte))
            .map(|m| with_rest(m));
        let nested = || {
            let owner = caller_qn?.rsplit_once("::")?.0;
            let segs: Vec<&str> = owner.split("::").collect();
            (0..segs.len()).rev().find_map(|i| {
                let scope = segs[..=i].join("::");
                self.ex_scopes
                    .contains(&format!("{scope}::{head}"))
                    .then(|| format!("{}.{rh}", segs[..=i].join(".")))
            })
        };
        let full = aliased.or_else(nested).unwrap_or_else(|| rh.to_string());
        if !self.ex_modules.contains(&full) {
            return Some(Scoped::External(full));
        }
        // Its own functions, a private one only from inside it.
        let cids: Vec<CallableId> = self
            .ex_names
            .get(&r.name)
            .and_then(|named| named.get(&full))
            .into_iter()
            .flatten()
            .filter(|f| {
                f.takes(r.arity) && (!f.private || own.as_deref() == Some(full.as_str()))
            })
            .map(|f| f.id)
            .collect();
        let cids = if cids.is_empty() {
            self.elixir_generated(&full, &r.name, r.arity)
        } else {
            cids
        };
        if !cids.is_empty() {
            return Some(Scoped::Bound {
                cids,
                certain: true,
            });
        }
        let outside_use = self
            .ex_uses
            .get(&full)
            .into_iter()
            .flatten()
            .find(|u| !self.ex_modules.contains(*u));
        Some(match outside_use {
            Some(u) => Scoped::External(u.clone()),
            None => Scoped::Refused(full),
        })
    }

    fn build_perl(&mut self, graph: &Graph, facts: &[FileFacts]) {
        if !facts.iter().any(|f| f.language == "perl") {
            return;
        }
        let mut ids: Vec<&cgg_core::graph::CallableNode> = graph
            .callables
            .values()
            .filter(|c| c.language == "perl")
            .collect();
        ids.sort_by_key(|c| (c.file, c.start_byte, c.id));
        for c in ids {
            let (pkg, name) = c
                .qualified_name
                .rsplit_once("::")
                .unwrap_or(("main", c.qualified_name.as_str()));
            self.perl_subs
                .entry((pkg.to_string(), name.to_string()))
                .or_default()
                .push(c.id);
        }
        self.perl_packages.insert("main".to_string());
        for f in facts.iter().filter(|f| f.language == "perl") {
            for imp in &f.imports {
                match imp.kind.as_str() {
                    "perl-package" => {
                        self.perl_packages.insert(imp.path.clone());
                    }
                    "perl-isa" => {
                        let v = self.perl_isa.entry(imp.alias.clone()).or_default();
                        if !v.contains(&imp.path) {
                            v.push(imp.path.clone());
                            self.perl_derived
                                .entry(imp.path.clone())
                                .or_default()
                                .push(imp.alias.clone());
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// The subs named `name` of the packages derived from `pkg`: what a
    /// role or a base class calls on its object without defining it.
    fn perl_derived_subs(&self, pkg: &str, name: &str) -> Vec<CallableId> {
        let mut out = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        let mut stack = vec![pkg];
        while let Some(p) = stack.pop() {
            for d in self.perl_derived.get(p).into_iter().flatten() {
                if seen.len() > 256 || !seen.insert(d) {
                    continue;
                }
                match self.perl_subs.get(&(d.clone(), name.to_string())) {
                    Some(cids) => out.extend(cids),
                    None => stack.push(d),
                }
            }
        }
        out
    }

    /// A Perl method call on the caller's invocant (`$self->m()` after
    /// `my $self = shift;`, `$self->SUPER::m()`): the sub `m` of the
    /// caller's package, else of its bases depth-first in declaration
    /// order (Perl's default method resolution). Not found, with a base
    /// outside the tree on the way: external — the method is inherited
    /// from the dependency; with every base in the tree, the subs its
    /// subclasses or the classes composing the role define, never certain.
    /// A class (`Pkg->m()`, `$x->m()` after `my $x = Pkg->new;`) is read the
    /// same way from its own package. `None` when nothing decides.
    pub(crate) fn resolve_perl(
        &self,
        r: &RefRecord,
        caller_qn: Option<&str>,
    ) -> Option<Scoped> {
        let class = (!r.invocant && self.perl_packages.contains(&r.receiver_hint))
            .then_some(r.receiver_hint.as_str());
        if !r.invocant && class.is_none() {
            // `My::Util::helper()`: the sub of that package, wherever the
            // call is written (a `.t` script's top level, another
            // package's sub). A package the tree does not declare is left
            // to the other readings.
            let Some((pkg, sub)) = r.name.rsplit_once("::") else {
                // `Mojo::File->new`: a class no file of the tree declares
                // (`Pkg::user->id` is a call on what a sub returns).
                let h = r.receiver_hint.as_str();
                let sub = h.rsplit_once("::").is_some_and(|(p, s)| {
                    self.perl_subs.contains_key(&(p.to_string(), s.to_string()))
                });
                return (!sub
                    && h.contains("::")
                    && h.chars()
                        .all(|c| c.is_alphanumeric() || c == '_' || c == ':'))
                .then(|| Scoped::External(h.to_string()));
            };
            if pkg.is_empty() || sub.is_empty() {
                return None;
            }
            let cids = self.perl_subs.get(&(pkg.to_string(), sub.to_string()))?;
            return Some(Scoped::Bound {
                cids: cids.clone(),
                certain: cids.len() == 1,
            });
        }
        let pkg = class.unwrap_or_else(|| {
            caller_qn
                .and_then(|q| q.rsplit_once("::"))
                .map_or("main", |(p, _)| p)
        });
        let mut stack: Vec<String> = if r.receiver_hint == "SUPER" {
            self.perl_isa.get(pkg)?.iter().rev().cloned().collect()
        } else {
            vec![pkg.to_string()]
        };
        let mut seen: HashSet<String> = HashSet::new();
        let mut outside: Option<String> = None;
        let mut autoload: Option<Vec<CallableId>> = None;
        let mut steps = 0;
        while let Some(p) = stack.pop() {
            steps += 1;
            if steps > 64 || !seen.insert(p.clone()) {
                continue;
            }
            if autoload.is_none() {
                autoload = self
                    .perl_subs
                    .get(&(p.clone(), "AUTOLOAD".to_string()))
                    .cloned();
            }
            if let Some(cids) = self.perl_subs.get(&(p.clone(), r.name.clone())) {
                return Some(Scoped::Bound {
                    cids: cids.clone(),
                    certain: cids.len() == 1 && !r.weak_receiver_type,
                });
            }
            let declared = self.perl_packages.contains(&p);
            if !declared && outside.is_none() {
                outside = Some(p.clone());
            }
            if let Some(bases) = self.perl_isa.get(&p) {
                stack.extend(bases.iter().rev().cloned());
            }
        }
        // Perl calls `AUTOLOAD` for a method no package of the chain has.
        if let Some(cids) = autoload.filter(|_| {
            outside.is_none()
                && !matches!(
                    r.name.as_str(),
                    // `UNIVERSAL`'s, and what an object system gives.
                    "import"
                        | "can"
                        | "isa"
                        | "DOES"
                        | "VERSION"
                        | "new"
                        | "meta"
                        | "does"
                )
        }) {
            return Some(Scoped::Bound {
                cids,
                certain: false,
            });
        }
        if r.weak_receiver_type {
            return None;
        }
        if outside.is_none() && r.invocant && r.receiver_hint != "SUPER" {
            let cids = self.perl_derived_subs(pkg, &r.name);
            if !cids.is_empty() && cids.len() <= PERL_DERIVED_CAP {
                return Some(Scoped::Bound {
                    cids,
                    certain: false,
                });
            }
        }
        outside.map(Scoped::External)
    }

    fn build_zig(&mut self, graph: &'a Graph, facts: &'a [FileFacts]) {
        if !facts.iter().any(|f| f.language == "zig") {
            return;
        }
        let mut spans: HashMap<FileId, Vec<(u32, u32)>> = HashMap::new();
        // Synthetic callables (`--module-scope-calls`' file-wide
        // `<module>`) contain nothing: as a container they would make
        // every top-level definition nested.
        for c in graph
            .callables
            .values()
            .filter(|c| c.language == "zig" && !c.synthetic)
        {
            spans
                .entry(c.file)
                .or_default()
                .push((c.start_byte, c.end_byte));
        }
        let mut ids: Vec<&cgg_core::graph::CallableNode> = graph
            .callables
            .values()
            .filter(|c| c.language == "zig")
            .collect();
        ids.sort_by_key(|c| (c.file, c.start_byte, c.id));
        for c in ids {
            let nested = spans.get(&c.file).is_some_and(|v| {
                v.iter().any(|&(s, e)| {
                    s <= c.start_byte
                        && c.end_byte <= e
                        && (s, e) != (c.start_byte, c.end_byte)
                })
            });
            if !nested {
                self.zig_top
                    .entry(c.file)
                    .or_default()
                    .entry(c.simple_name.as_str())
                    .or_default()
                    .push(c.id);
            }
        }
        // Containers: each callable is a member of the innermost container
        // around it (an anonymous one included, so a generic's `return
        // struct { … }` keeps its methods to itself).
        let mut by_file: HashMap<FileId, Vec<&cgg_core::graph::CallableNode>> =
            HashMap::new();
        for c in graph.callables.values().filter(|c| c.language == "zig") {
            by_file.entry(c.file).or_default().push(c);
            self.zig_spans.insert(c.id, (c.start_byte, c.end_byte));
            if c.signature_hint.trim_end().ends_with(" type") {
                self.zig_type_fns.insert(c.id);
            }
            self.zig_file_of.insert(c.id, c.file);
            if let Some(ret) = zig_return_type(&c.signature_hint) {
                self.zig_returns.insert(c.id, ret);
            }
        }
        for f in facts.iter().filter(|f| f.language == "zig") {
            self.zig_facts.insert(f.file, f);
            for v in &f.zig_values {
                self.zig_values
                    .entry((f.file, v.container))
                    .or_default()
                    .insert(v.name.as_str(), v);
            }
            if !f.zig_param_returns.is_empty() {
                let of: HashMap<u32, Option<(u32, u32)>> =
                    f.zig_param_returns.iter().copied().collect();
                for c in by_file.get(&f.file).into_iter().flatten() {
                    if let Some(own) = of.get(&c.start_byte) {
                        self.zig_returns.remove(&c.id);
                        if let Some(own) = own {
                            self.zig_param_returns.insert(c.id, *own);
                        }
                    }
                }
            }
            if f.type_spans.is_empty() {
                continue;
            }
            self.zig_containers.insert(
                f.file,
                f.type_spans
                    .iter()
                    .map(|t| (t.start_byte, t.end_byte))
                    .collect(),
            );
            let named: Vec<(&'a str, u32, u32)> = f
                .type_spans
                .iter()
                .filter(|t| !t.name.is_empty())
                .map(|t| (t.name.as_str(), t.start_byte, t.end_byte))
                .collect();
            let mut around: Vec<(&'a str, u32, u32)> = named.clone();
            // A container declared in a function is in scope there.
            let parents: HashSet<&str> = named
                .iter()
                .filter_map(|(n, _, _)| n.rsplit_once('.').map(|(p, _)| p))
                .collect();
            for c in by_file.get(&f.file).into_iter().flatten() {
                if parents.contains(c.qualified_name.as_str()) {
                    around.push((c.qualified_name.as_str(), c.start_byte, c.end_byte));
                }
            }
            around.sort_by_key(|(_, s, e)| (e - s, *s));
            self.zig_around.insert(f.file, around);
            let types = self.zig_types.entry(f.file).or_default();
            for (n, s, e) in named {
                let spans = types.entry(n).or_default();
                if !spans.contains(&(s, e)) {
                    spans.push((s, e));
                }
            }
            for t in f.type_spans.iter().filter(|t| !t.decls.is_empty()) {
                let slot = self
                    .zig_decls
                    .entry((f.file, t.start_byte, t.end_byte))
                    .or_default();
                for (n, v) in &t.decls {
                    slot.entry(n.as_str()).or_insert_with(|| v.clone());
                }
            }
            let mut cs = by_file.remove(&f.file).unwrap_or_default();
            for (at, result) in &f.zig_type_results {
                for c in cs.iter().filter(|c| c.start_byte == *at) {
                    self.zig_type_results.insert(c.id, result.clone());
                }
            }
            cs.sort_by_key(|c| (c.start_byte, c.id));
            for c in cs {
                let inner = f
                    .type_spans
                    .iter()
                    .filter(|t| t.start_byte <= c.start_byte && c.end_byte <= t.end_byte)
                    .min_by_key(|t| (t.end_byte - t.start_byte, t.start_byte));
                if let Some(t) = inner {
                    self.zig_members
                        .entry((f.file, t.start_byte, t.end_byte))
                        .or_default()
                        .entry(c.simple_name.as_str())
                        .or_default()
                        .push(c.id);
                }
            }
        }
        for f in facts.iter().filter(|f| f.language == "zig") {
            self.paths.insert(f.file, f.path.as_path());
            self.zig_by_path.entry(normalize(&f.path)).or_insert(f.file);
            if let Some(stem) = f.path.file_stem() {
                self.zig_names.insert(stem.to_string_lossy().into_owned());
            }
            // Inside the tree: a directory it sits in names no package.
            let tree = std::path::PathBuf::from(f.path_in_tree().into_owned());
            if let Some(dir) = tree.parent() {
                for c in dir.components() {
                    if let std::path::Component::Normal(n) = c {
                        self.zig_names.insert(n.to_string_lossy().into_owned());
                    }
                }
            }
            let mut binds: HashMap<String, ZigBind> = HashMap::new();
            // Names bound inside a function (`ImportRecord::scope`). A use
            // inside a block binding the name is that block's binding
            // (`zig_scoped_binds`, read by site). Zig allows no shadowing
            // and no use of an undeclared name, so a use of such a name
            // read with no site (a path followed from another file or
            // through an alias) can only be some block's binding of it:
            // one that every block binds alike is followed file-wide, one
            // bound differently only by site, and a file-level binding of
            // the name wins.
            let mut scoped: Vec<(String, ZigBind)> = Vec::new();
            let mut conflicting: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            let mut by_site: HashMap<String, ScopedZigBinds> = HashMap::new();
            for imp in &f.imports {
                let name = imp.alias.trim();
                if let Some(span) = imp.scope {
                    let bind = match imp.kind.as_str() {
                        "import" if !name.is_empty() => {
                            Some(ZigBind::Import(imp.path.trim().into()))
                        }
                        "import-member" if !name.is_empty() => {
                            imp.path.trim().split_once('#').map(|(s, m)| {
                                ZigBind::ImportMember(s.to_string(), m.to_string())
                            })
                        }
                        "zig-instance" => Some(ZigBind::Instance(imp.path.clone())),
                        _ => None,
                    };
                    if let Some(bind) = bind {
                        by_site
                            .entry(name.to_string())
                            .or_default()
                            .push((span, bind.clone()));
                        match scoped.iter().find(|(n, _)| n == name) {
                            Some((_, prev)) if !prev.same_as(&bind) => {
                                conflicting.insert(name.to_string());
                            }
                            Some(_) => {}
                            None => scoped.push((name.to_string(), bind)),
                        }
                    }
                    continue;
                }
                match imp.kind.as_str() {
                    "import" if !name.is_empty() => {
                        binds.insert(
                            name.to_string(),
                            ZigBind::Import(imp.path.trim().into()),
                        );
                    }
                    "alias" if !name.is_empty() => {
                        binds.insert(
                            name.to_string(),
                            ZigBind::Alias(imp.path.trim().into()),
                        );
                    }
                    "import-member" if !name.is_empty() => {
                        if let Some((spec, members)) = imp.path.trim().split_once('#') {
                            binds.insert(
                                name.to_string(),
                                ZigBind::ImportMember(
                                    spec.to_string(),
                                    members.to_string(),
                                ),
                            );
                        }
                    }
                    "zig-instance" => {
                        binds.insert(
                            name.to_string(),
                            ZigBind::Instance(imp.path.clone()),
                        );
                    }
                    "zig-module" => {
                        if let Some(dir) = f.path.parent() {
                            self.zig_modules.push((
                                normalize(dir),
                                name.to_string(),
                                normalize(&dir.join(imp.path.trim())),
                            ));
                        }
                    }
                    _ => {}
                }
            }
            for (name, bind) in scoped {
                if !conflicting.contains(&name) {
                    binds.entry(name).or_insert(bind);
                }
            }
            self.zig_binds.insert(f.file, binds);
            if !by_site.is_empty() {
                self.zig_scoped_binds.insert(f.file, by_site);
            }
        }
        self.zig_modules.sort();
        self.zig_modules.dedup();
    }

    /// The module names the tree's build scripts declare.
    /// What `name` is bound to in Zig file `file`: at byte `site` of it,
    /// the binding of the innermost block around the site that binds it
    /// (a function-local `const x = @import(…)`); otherwise, and with no
    /// site, the file's binding ([`LibIndex::zig_binds`]).
    fn zig_bind(&self, file: FileId, name: &str, site: Option<u32>) -> Option<&ZigBind> {
        if let Some(site) = site
            && let Some(b) = self
                .zig_scoped_binds
                .get(&file)
                .and_then(|m| m.get(name))
                .and_then(|v| {
                    v.iter()
                        .filter(|((s, e), _)| *s <= site && site < *e)
                        .min_by_key(|((s, e), _)| (e - s, std::cmp::Reverse(*s)))
                })
        {
            return Some(&b.1);
        }
        self.zig_binds.get(&file)?.get(name)
    }

    pub(crate) fn zig_module_names(&self) -> impl Iterator<Item = &str> {
        self.zig_modules.iter().map(|(_, n, _)| n.as_str())
    }

    /// Where `@import(spec)`, written in `from`, leads.
    fn zig_target(&self, from: FileId, spec: &str) -> Target {
        let spec = spec.trim();
        let here = self.paths.get(&from).map(|p| normalize(p));
        if spec.ends_with(".zig") || spec.ends_with(".zon") {
            let Some(dir) = here
                .as_ref()
                .and_then(|p| p.parent().map(Path::to_path_buf))
            else {
                return Target::Unknown;
            };
            return match self.zig_by_path.get(&normalize(&dir.join(spec))) {
                Some(f) => Target::File(*f),
                None => Target::Unknown,
            };
        }
        // A module a build script of the tree declares: the nearest one
        // above the importer, else the one declaration of the name.
        let declared: Vec<&(PathBuf, String, PathBuf)> = self
            .zig_modules
            .iter()
            .filter(|(_, n, _)| n == spec)
            .collect();
        let nearest = declared
            .iter()
            .filter(|(dir, _, _)| here.as_ref().is_some_and(|h| h.starts_with(dir)))
            .max_by_key(|(dir, _, _)| dir.components().count())
            .or(match declared.as_slice() {
                [one] => Some(one),
                _ => None,
            });
        if let Some((dir, _, root)) = nearest {
            // One script gives the name to two files: which is not known.
            if declared.iter().any(|(d, _, r)| d == dir && r != root) {
                return Target::Unknown;
            }
            return match self.zig_by_path.get(root) {
                Some(f) => Target::File(*f),
                None => Target::Unknown,
            };
        }
        if !declared.is_empty() {
            return Target::Unknown;
        }
        // A module whose root file is named after its directory
        // (`lib/std/std.zig` in the Zig tree itself).
        let rooted: Vec<FileId> = self
            .zig_by_path
            .iter()
            .filter(|(p, _)| {
                p.file_stem().is_some_and(|s| s == spec)
                    && p.parent()
                        .and_then(|d| d.file_name())
                        .is_some_and(|d| d == spec)
            })
            .map(|(_, f)| *f)
            .collect();
        match rooted.as_slice() {
            [one] => Target::File(*one),
            [] if !self.zig_names.contains(spec) => Target::External(spec.to_string()),
            _ => Target::Unknown,
        }
    }

    /// Module-path resolution of a Zig call written through the file's
    /// imports (`std.debug.print()`, `link.addRunArtifact()`): each
    /// segment a file-level `@import` or alias of the file reached so
    /// far, the call a function declared in the file the path ends in.
    /// `None` when the path enters a type or value, or nothing decides.
    pub(crate) fn resolve_zig(&self, file: FileId, r: &RefRecord) -> Option<Scoped> {
        let rh = r.receiver_hint.trim();
        if rh.is_empty() {
            // A bare call of a file-level alias (`const f =
            // @import("x.zig").f;`, `const f = mod.path.f;`): the one
            // declaration the alias names, never a same-named function of
            // another file.
            let Some(bind) = self.zig_bind(file, &r.name, Some(r.site_byte)) else {
                // `const run = start;` names `start`.
                let v = self
                    .zig_values
                    .get(&(file, u32::MAX))?
                    .get(r.name.as_str())?;
                return if v.field {
                    None
                } else {
                    self.zig_follow(file, r.name.clone())
                };
            };
            return match bind {
                ZigBind::Import(_) | ZigBind::Instance(_) => None,
                ZigBind::Alias(_) | ZigBind::ImportMember(..) => {
                    self.zig_follow(file, r.name.clone())
                }
            };
        }
        // `@This().f()`: the container written around the call.
        if rh.trim_end_matches(['(', ')']) == "@This" {
            let segs = [rh.to_string()];
            return self.zig_member_call(file, &segs, &r.name, Some(r.site_byte), 0);
        }
        if let Some(open) = rh.find('(') {
            let shape = zig_shape(rh);
            if let Some(ty) = shape
                .as_ref()
                .and_then(|e| self.zig_built(file, e, Some(r.site_byte), 0))
            {
                return self.zig_member_of(ty, &r.name, rh, 0);
            }
            // A chain is not what its first call builds.
            if shape.is_some_and(|e| e.matches('(').count() > 1 || !e.ends_with(')')) {
                return None;
            }
            return self.zig_generic_call(
                file,
                &rh[..open],
                &r.name,
                Some(r.site_byte),
                0,
            );
        }
        let segs: Vec<&str> = rh.split('.').collect();
        if !segs
            .iter()
            .all(|s| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_'))
        {
            return None;
        }
        let segs: Vec<String> = segs.into_iter().map(str::to_string).collect();
        let Some((g, _)) = self.zig_walk(file, &segs, Some(r.site_byte), 0) else {
            // The receiver is a value typed as a container (WS14b): the
            // call is that container's member.
            return self.zig_member_call(file, &segs, &r.name, Some(r.site_byte), 0);
        };
        let g = match g {
            Target::File(g) => g,
            Target::External(m) => return Some(Scoped::External(m)),
            Target::Unknown => return None,
        };
        self.zig_follow(g, r.name.clone())
    }

    /// The call of a receiver whose type its plugin read
    /// ([`cgg_core::ZigSite`]): the member its type declares. `None` when
    /// that does not lead to a type.
    pub(crate) fn resolve_zig_site(&self, file: FileId, r: &RefRecord) -> Option<Scoped> {
        let recv = self.zig_facts.get(&file)?.zig_receiver(r)?;
        let fuel = std::cell::Cell::new(ZIG_FUEL);
        let (ty, _) = self.zig_eval(file, recv, r.site_byte, &fuel)?;
        let missing = || Some(Scoped::Refused(r.receiver_hint.clone()));
        match ty {
            // A file is a struct: its functions, and the names it gives
            // others'.
            ZigTy::File(g) => self.zig_follow(g, r.name.clone()).or_else(|| {
                let values = self.zig_values.get(&(g, u32::MAX));
                let declared = |n: &str| {
                    values.is_some_and(|v| v.contains_key(n))
                        || self.zig_top.get(&g).is_some_and(|t| t.contains_key(n))
                        || self.zig_binds.get(&g).is_some_and(|b| b.contains_key(n))
                };
                match declared("usingnamespace") || declared(&r.name) {
                    true => None,
                    false => missing(),
                }
            }),
            ZigTy::Container(g, s, _) => {
                // A tuple is indexed (`entry[1].f()`), which is not read; a
                // field holds a function, whose name others may share
                // (`self.vtable.alloc()`): the by-name lookup's.
                let open = self
                    .zig_values
                    .get(&(g, s))
                    .is_none_or(|v| v.get(r.name.as_str()).is_some_and(|v| v.field));
                match self.zig_member_of(ty, &r.name, &r.receiver_hint, 0) {
                    Some(Scoped::Refused(_)) if open => None,
                    found => found,
                }
            }
            ZigTy::External(m) => Some(Scoped::External(m)),
        }
    }

    /// The type of `expr` ([`cgg_core::ZigSite`]) written at `site` of
    /// `file`, and whether it is a value rather than the type itself.
    fn zig_eval(
        &self,
        file: FileId,
        expr: &str,
        site: u32,
        fuel: &std::cell::Cell<u32>,
    ) -> Option<(ZigTy, bool)> {
        let mut segs = zig_segments(expr);
        let head = segs.next()?;
        // `const Self = @This();` in a file is the file.
        let step = |(ty, value), seg: ZigSeg| match ty {
            ZigTy::Container(g, 0, _) => (ZigTy::File(g), value | seg.instance),
            ty => (ty, value | seg.instance),
        };
        let mut at = step(self.zig_head(file, head, site, fuel)?, head);
        for seg in segs {
            at = step(self.zig_next(at, seg, (file, site), fuel)?, seg);
        }
        Some(at)
    }

    fn zig_head(
        &self,
        file: FileId,
        seg: ZigSeg,
        site: u32,
        fuel: &std::cell::Cell<u32>,
    ) -> Option<(ZigTy, bool)> {
        fuel.set(fuel.get().checked_sub(1)?);
        if let Some(at) = seg.name.strip_prefix("@at:") {
            let at: u32 = at.parse().ok()?;
            let &(s, e) = self
                .zig_containers
                .get(&file)?
                .iter()
                .find(|(s, _)| *s == at)?;
            return Some((ZigTy::Container(file, s, e), true));
        }
        let around = || {
            let mut v: Vec<(u32, u32)> = self
                .zig_containers
                .get(&file)
                .into_iter()
                .flatten()
                .copied()
                .filter(|(s, e)| *s <= site && site < *e)
                .collect();
            v.sort_by_key(|(s, e)| e - s);
            v
        };
        if let Some(args) = seg.args {
            // A function of a container around the site, or of the file.
            let own = around()
                .into_iter()
                .find_map(|(s, e)| self.zig_members.get(&(file, s, e))?.get(seg.name))
                .or_else(|| self.zig_top.get(&file)?.get(seg.name));
            if let Some(fns) = own {
                return self.zig_call(fns, args, (file, site), fuel);
            }
            let ty = self.zig_built(file, &format!("{}()", seg.name), Some(site), 0)?;
            return Some((ty, !zig_type_name(seg.name)));
        }
        // Declared around the site, then what the file names.
        let declared = |s: u32| {
            let v = self.zig_values.get(&(file, s))?.get(seg.name)?;
            (!v.field).then_some(*v)
        };
        if let Some(v) = around().into_iter().find_map(|(s, _)| declared(s)) {
            return self.zig_value(file, v, fuel);
        }
        let name = [seg.name.to_string()];
        if let Some(ty) = self.zig_type(file, &name, Some(site), Some(site), 0) {
            let value = matches!(
                self.zig_bind(file, seg.name, Some(site)),
                Some(ZigBind::Instance(_))
            ) && !zig_type_name(seg.name);
            return Some((ty, value));
        }
        self.zig_value(file, declared(u32::MAX)?, fuel)
    }

    /// The type of a value or field file `file` declares.
    fn zig_value(
        &self,
        file: FileId,
        v: &cgg_core::ZigValue,
        fuel: &std::cell::Cell<u32>,
    ) -> Option<(ZigTy, bool)> {
        if v.expr.is_empty() || v.expr == v.name {
            return None;
        }
        // Inside its container, whose names it is written with.
        let site = v.container.checked_add(1).unwrap_or(0);
        self.zig_eval(file, &v.expr, site, fuel)
    }

    /// The member `seg` of a type or value: a field, a declaration, or what
    /// a call of one gives. `from` is where the expression is written.
    fn zig_next(
        &self,
        (ty, value): (ZigTy, bool),
        seg: ZigSeg,
        from: (FileId, u32),
        fuel: &std::cell::Cell<u32>,
    ) -> Option<(ZigTy, bool)> {
        fuel.set(fuel.get().checked_sub(1)?);
        let g = match ty {
            ZigTy::External(m) => {
                let Some(args) = seg.args else {
                    // A field of a value of a package's type may hold
                    // anything.
                    return (!value).then_some((ZigTy::External(m), false));
                };
                // `gpa.create(App)`, `gpa.alloc(App, n)`.
                if matches!(m.as_str(), "std") && ZIG_ALLOCATES.contains(&seg.name) {
                    let ty = args
                        .split(',')
                        .next()
                        .filter(|a| *a != "_" && !a.is_empty())?;
                    let (ty, _) =
                        self.zig_eval(from.0, &ty.replace('/', "."), from.1, fuel)?;
                    return Some((ty, true));
                }
                let kept = if value {
                    ZIG_SAME_LIBRARY.contains(&seg.name)
                } else {
                    seg.name.starts_with("init") || zig_type_name(seg.name)
                };
                return kept.then(|| (ZigTy::External(m), !zig_type_name(seg.name)));
            }
            ZigTy::File(g) => (g, u32::MAX, u32::MAX),
            ZigTy::Container(g, s, e) => (g, s, e),
        };
        let (g, s, e) = g;
        let file = s == u32::MAX;
        if let Some(args) = seg.args {
            let fns = if file {
                self.zig_top.get(&g).and_then(|t| t.get(seg.name))
            } else {
                self.zig_members
                    .get(&(g, s, e))
                    .and_then(|t| t.get(seg.name))
            };
            if let Some(fns) = fns {
                return self.zig_call(fns, args, from, fuel);
            }
            // `pub const init = other.init;`
            let alias = if file {
                self.zig_follow(g, seg.name.to_string())?
            } else {
                let v = self.zig_decls.get(&(g, s, e))?.get(seg.name)?;
                self.zig_alias_call(g, (s, e), v, 1)?
            };
            return match alias {
                Scoped::Bound {
                    cids,
                    certain: true,
                } => self.zig_call(&cids, args, from, fuel),
                _ => None,
            };
        }
        if let Some(v) = self.zig_values.get(&(g, s)).and_then(|v| v.get(seg.name)) {
            return self.zig_value(g, v, fuel);
        }
        let name = [seg.name.to_string()];
        let nested = if file {
            self.zig_type(g, &name, None, None, 0)
        } else {
            self.zig_nested(ZigTy::Container(g, s, e), &name, 0)
        };
        nested.map(|ty| (ty, !zig_type_name(seg.name)))
    }

    /// What a call of the one function `fns` holds gives: a type function's
    /// container, the declared return type, or the type it is handed.
    fn zig_call(
        &self,
        fns: &[CallableId],
        args: &str,
        from: (FileId, u32),
        fuel: &std::cell::Cell<u32>,
    ) -> Option<(ZigTy, bool)> {
        let [f] = fns else {
            return None;
        };
        if let Some(&(i, params)) = self.zig_param_returns.get(f) {
            let args: Vec<&str> = args.split(',').collect();
            // A method call writes no receiver.
            let skipped = params.checked_sub(args.len() as u32).filter(|n| *n <= 1)?;
            let ty = args.get(i.checked_sub(skipped)? as usize)?;
            if *ty == "_" || ty.is_empty() {
                return None;
            }
            let (ty, _) = self.zig_eval(from.0, &ty.replace('/', "."), from.1, fuel)?;
            return Some((ty, true));
        }
        if self.zig_type_fns.contains(f) {
            return Some((self.zig_result(fns, 0)?, false));
        }
        let &(at, _) = self.zig_spans.get(f)?;
        let g = *self.zig_file_of.get(f)?;
        let (ty, _) = self.zig_eval(g, self.zig_returns.get(f)?, at, fuel)?;
        Some((ty, true))
    }

    /// `name` in Zig file `g`: its one top-level declaration there, or,
    /// when `g` binds `name` to an alias or an imported member, what that
    /// names, followed.
    fn zig_follow(&self, mut g: FileId, mut name: String) -> Option<Scoped> {
        // The name may itself be a re-export of the file reached:
        // `pub const checksum = @import("vsr/checksum.zig").checksum;`.
        for _ in 0..MAX_DEPTH {
            if let Some(cands) = self.zig_top.get(&g).and_then(|t| t.get(name.as_str())) {
                return match cands.as_slice() {
                    [_] => Some(Scoped::Bound {
                        cids: cands.clone(),
                        certain: true,
                    }),
                    _ => None,
                };
            }
            let Some(bind) = self.zig_binds.get(&g).and_then(|b| b.get(&name)) else {
                // `pub const run = start;`: another name for a declaration
                // of the file.
                let v = self.zig_values.get(&(g, u32::MAX))?.get(name.as_str())?;
                if v.field || v.expr.is_empty() || v.expr.contains(['.', '(', '!', '@']) {
                    return None;
                }
                name = v.expr.clone();
                continue;
            };
            let path: Vec<String> = match bind {
                ZigBind::Alias(p) => p.split('.').map(str::to_string).collect(),
                ZigBind::ImportMember(spec, members) => {
                    // Resolved from `g`: the import spec, then the members.
                    let mut p = vec![format!("@{spec}")];
                    p.extend(members.split('.').map(str::to_string));
                    p
                }
                ZigBind::Import(_) | ZigBind::Instance(_) => return None,
            };
            let (last, prefix) = path.split_last()?;
            let target =
                if let Some(spec) = prefix.first().and_then(|h| h.strip_prefix('@')) {
                    match self.zig_target(g, spec) {
                        Target::File(f) if prefix.len() == 1 => Target::File(f),
                        Target::File(f) => self.zig_walk(f, &prefix[1..], None, 0)?.0,
                        other => other,
                    }
                } else {
                    self.zig_walk(g, prefix, None, 0)?.0
                };
            match target {
                Target::File(f) => {
                    g = f;
                    name = last.clone();
                }
                Target::External(m) => return Some(Scoped::External(m)),
                Target::Unknown => return None,
            }
        }
        None
    }

    /// A call on a receiver typed as a Zig container (`surface.close()`
    /// with `surface: *Surface`, `Surface = @import("surface.zig")
    /// .Surface`): the one member of that name the container declares —
    /// a function, or a declaration aliasing one (`pub const frame =
    /// Functions(@This()).frame;`, followed). `None` when the type is not
    /// found or the member is not one callable of it; refused when the
    /// container declares nothing of that name (a field holding a
    /// function pointer is not a same-named function elsewhere).
    fn zig_member_call(
        &self,
        file: FileId,
        segs: &[String],
        name: &str,
        site: Option<u32>,
        depth: u8,
    ) -> Option<Scoped> {
        if depth > 4 {
            return None;
        }
        let ty = self.zig_type(file, segs, site, site, 0)?;
        self.zig_member_of(ty, name, &segs.join("."), depth)
    }

    /// The member `name` of `ty`, written `recv` at the call.
    fn zig_member_of(
        &self,
        ty: ZigTy,
        name: &str,
        recv: &str,
        depth: u8,
    ) -> Option<Scoped> {
        let members = match ty {
            ZigTy::External(m) => return Some(Scoped::External(m)),
            ZigTy::File(g) => self.zig_top.get(&g)?.get(name)?,
            ZigTy::Container(g, s, e) => {
                match self.zig_members.get(&(g, s, e)).and_then(|m| m.get(name)) {
                    Some(m) => m,
                    None => {
                        return match self
                            .zig_decls
                            .get(&(g, s, e))
                            .and_then(|d| d.get(name))
                        {
                            Some(value) => {
                                self.zig_alias_call(g, (s, e), value, depth + 1)
                            }
                            // `usingnamespace` adds members not read here.
                            None if self
                                .zig_values
                                .get(&(g, s))
                                .is_some_and(|v| v.contains_key("usingnamespace")) =>
                            {
                                None
                            }
                            None => Some(Scoped::Refused(recv.to_string())),
                        };
                    }
                }
            }
        };
        match members.as_slice() {
            [_] => Some(Scoped::Bound {
                cids: members.clone(),
                certain: true,
            }),
            _ => None,
        }
    }

    /// What a container-level alias of a function names, from the file
    /// `g` it is declared in: `Fn(args).member` (a type function's
    /// member) or `a.b.member` (a path). `None` when it is neither, or
    /// does not lead to one function.
    fn zig_alias_call(
        &self,
        g: FileId,
        within: (u32, u32),
        value: &str,
        depth: u8,
    ) -> Option<Scoped> {
        let value: String = value.split_whitespace().collect();
        if let Some(open) = value.find('(') {
            let close = value.rfind(')')?;
            let member = value[close + 1..].strip_prefix('.')?;
            if member.contains('.') || member.is_empty() {
                return None;
            }
            return match self.zig_generic_call(g, &value[..open], member, None, depth)? {
                b @ Scoped::Bound { .. } => Some(b),
                _ => None,
            };
        }
        let segs: Vec<String> = value.split('.').map(str::to_string).collect();
        let (member, prefix) = segs.split_last()?;
        if prefix.is_empty() {
            return None;
        }
        // `C.as` with `const C = Common(Self, Private);` in the same
        // container: the member of the type `Common` builds.
        if let [head] = prefix
            && let Some(built) = self
                .zig_decls
                .get(&(g, within.0, within.1))
                .and_then(|d| d.get(head.as_str()))
        {
            let built: String = built.split_whitespace().collect();
            let open = built.find('(')?;
            if !built.ends_with(')') {
                return None;
            }
            return match self.zig_generic_call(
                g,
                &built[..open],
                member,
                None,
                depth + 1,
            )? {
                b @ Scoped::Bound { .. } => Some(b),
                _ => None,
            };
        }
        match self.zig_member_call(g, prefix, member, None, depth)? {
            b @ Scoped::Bound { .. } => Some(b),
            _ => None,
        }
    }

    /// A call on what a call returns (`callee` is the part before the
    /// arguments). Through a dependency, external. In the tree, when the
    /// callee is a type function (`list.Managed(T).init()`, returning
    /// `type`): the one member of that name of the container it returns
    /// (its outermost `struct { … }`), else refused — a same-named
    /// function elsewhere is not the callee. Any other callee: `None`.
    fn zig_generic_call(
        &self,
        file: FileId,
        callee: &str,
        name: &str,
        site: Option<u32>,
        depth: u8,
    ) -> Option<Scoped> {
        if depth > 4 {
            return None;
        }
        let segs: Vec<String> = callee.split('.').map(str::to_string).collect();
        if !segs
            .iter()
            .all(|s| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_'))
        {
            return None;
        }
        let (fname, prefix) = segs.split_last()?;
        // The function called: of the file the prefix names (a module
        // path), or of the container it names (`IO.init`).
        let (g, fns) = if prefix.is_empty() {
            match self.zig_top.get(&file).and_then(|t| t.get(fname.as_str())) {
                Some(f) => (file, f),
                // `const Common = @import("../class.zig").Common;`: the
                // function the alias names, in its file.
                None => {
                    return match self.zig_bind(file, fname.as_str(), site)? {
                        ZigBind::ImportMember(spec, members) => {
                            match self.zig_target(file, spec) {
                                Target::File(f2) => self.zig_generic_call(
                                    f2,
                                    members,
                                    name,
                                    None,
                                    depth + 1,
                                ),
                                Target::External(m) => Some(Scoped::External(m)),
                                Target::Unknown => None,
                            }
                        }
                        ZigBind::Alias(path) if path != fname => {
                            self.zig_generic_call(file, path, name, site, depth + 1)
                        }
                        _ => None,
                    };
                }
            }
        } else {
            match self.zig_walk(file, prefix, site, 0).map(|(t, _)| t) {
                Some(Target::File(g)) => (g, self.zig_top.get(&g)?.get(fname.as_str())?),
                Some(Target::External(m)) => return Some(Scoped::External(m)),
                Some(Target::Unknown) => return None,
                None => match self.zig_type(file, prefix, None, site, 0)? {
                    ZigTy::External(m) => return Some(Scoped::External(m)),
                    ZigTy::File(g) => (g, self.zig_top.get(&g)?.get(fname.as_str())?),
                    ZigTy::Container(g, s, e) => {
                        (g, self.zig_members.get(&(g, s, e))?.get(fname.as_str())?)
                    }
                },
            }
        };
        let refused = || Some(Scoped::Refused(callee.to_string()));
        let [f] = fns.as_slice() else {
            return None;
        };
        // A plain function: the receiver is what it is declared to
        // return (`IO.init()` returning `!IO`, `Self`, `@This()`), WS14b.
        if !self.zig_type_fns.contains(f) {
            let ret = self.zig_returns.get(f)?;
            let fg = *self.zig_file_of.get(f)?;
            let &(fs, _) = self.zig_spans.get(f)?;
            let ty = if ret == "@This" {
                // The container around the function, else its file.
                self.zig_type(fg, &["@This()".to_string()], Some(fs), None, 0)?
            } else {
                let rsegs: Vec<String> = ret.split('.').map(str::to_string).collect();
                self.zig_type(fg, &rsegs, Some(fs), None, 0)?
            };
            return self.zig_member_of(ty, name, callee, depth);
        }
        let Some(&(fs, fe)) = self.zig_spans.get(f) else {
            return refused();
        };
        // The containers the function returns: those in its body not
        // nested in another container of it.
        let inside: Vec<(u32, u32)> = self
            .zig_containers
            .get(&g)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&(s, e)| {
                fs <= s
                    && e <= fe
                    && (self.zig_members.contains_key(&(g, s, e))
                        || self.zig_decls.contains_key(&(g, s, e)))
            })
            .collect();
        let outer = |(s, e): (u32, u32)| {
            !inside
                .iter()
                .any(|&(s2, e2)| s2 <= s && e <= e2 && (s2, e2) != (s, e))
        };
        let mut found: Vec<CallableId> = Vec::new();
        let mut aliased: Option<((u32, u32), &str)> = None;
        for &(s, e) in inside.iter().filter(|&&k| outer(k)) {
            if let Some(m) = self.zig_members.get(&(g, s, e)).and_then(|m| m.get(name)) {
                found.extend(m.iter().copied());
            } else if let Some(v) =
                self.zig_decls.get(&(g, s, e)).and_then(|d| d.get(name))
            {
                aliased = Some(((s, e), v.as_str()));
            }
        }
        found.sort();
        found.dedup();
        match (found.as_slice(), aliased) {
            // Which of several containers is returned is the argument's.
            ([_, ..], _) => Some(Scoped::Bound {
                cids: found,
                certain: false,
            }),
            ([], Some((k, v))) => self.zig_alias_call(g, k, v, depth + 1),
            // It returns another function's result, which was not followed.
            ([], None) if inside.is_empty() => None,
            _ => refused(),
        }
    }

    /// The type `segs` names from `file`: through the file's bindings
    /// to another file, then a container that file declares. `site` (in
    /// `file`) lets a name resolve in the containers around it first
    /// (`Inner` inside `Outer` is `Outer.Inner`).
    fn zig_type(
        &self,
        file: FileId,
        segs: &[String],
        site: Option<u32>,
        bind_site: Option<u32>,
        depth: u8,
    ) -> Option<ZigTy> {
        if depth > MAX_DEPTH {
            return None;
        }
        let (head, rest) = segs.split_first()?;
        if head.starts_with("@This") {
            let site = site?;
            let inner = self
                .zig_containers
                .get(&file)
                .into_iter()
                .flatten()
                .filter(|(s, e)| *s <= site && site < *e)
                .min_by_key(|(s, e)| e - s);
            return Some(match inner {
                Some(&(s, e)) => ZigTy::Container(file, s, e),
                None => ZigTy::File(file),
            });
        }
        if let Some(bind) = self.zig_bind(file, head, bind_site) {
            let (g, path) = match bind {
                ZigBind::Alias(path) => {
                    let mut expanded: Vec<String> =
                        path.split('.').map(str::to_string).collect();
                    if expanded.first() == Some(head) {
                        return None;
                    }
                    expanded.extend(rest.iter().cloned());
                    return self.zig_type(file, &expanded, None, bind_site, depth + 1);
                }
                ZigBind::Instance(e) => {
                    let ty = self.zig_built(file, e, bind_site, depth + 1)?;
                    return self.zig_nested(ty, rest, depth);
                }
                ZigBind::Import(spec) => (self.zig_target(file, spec), rest.to_vec()),
                ZigBind::ImportMember(spec, members) => {
                    let mut p: Vec<String> =
                        members.split('.').map(str::to_string).collect();
                    p.extend(rest.iter().cloned());
                    (self.zig_target(file, spec), p)
                }
            };
            return match g {
                Target::File(g) if path.is_empty() => Some(ZigTy::File(g)),
                Target::File(g) => self.zig_type(g, &path, None, None, depth + 1),
                Target::External(m) => Some(ZigTy::External(m)),
                Target::Unknown => None,
            };
        }
        // `const Map = HashMap(u8);` in a container around the site.
        if let Some(at) = site.or(bind_site)
            && let Some(ty) = self.zig_containers.get(&file).and_then(|cs| {
                cs.iter()
                    .filter(|(s, e)| *s <= at && at < *e)
                    .filter_map(|&(s, e)| {
                        self.zig_decls.get(&(file, s, e))?.get(head.as_str())
                    })
                    .find_map(|v| {
                        let e = zig_shape(v).filter(|e| e.contains('('))?;
                        self.zig_built(file, &e, Some(at), depth + 1)
                    })
            })
        {
            return self.zig_nested(ty, rest, depth);
        }
        let types = self.zig_types.get(&file)?;
        let joined = segs.join(".");
        let find = |name: &str| {
            let spans = types.get(name)?;
            if let [(s, e)] = spans.as_slice() {
                return Some(ZigTy::Container(file, *s, *e));
            }
            // Several blocks each declare one: the one the call is in.
            let site = site.or(bind_site)?;
            spans
                .iter()
                .filter(|(s, e)| *s <= site && site < *e)
                .min_by_key(|(s, e)| e - s)
                .map(|&(s, e)| ZigTy::Container(file, s, e))
        };
        if let Some(site) = site {
            let around = self
                .zig_around
                .get(&file)
                .into_iter()
                .flatten()
                .filter(|(_, s, e)| *s <= site && site < *e);
            for (n, _, _) in around {
                if let Some(t) = find(&format!("{n}.{joined}")) {
                    return Some(t);
                }
            }
        }
        find(&joined)
    }

    /// The type the calls of `expr` build, from `file`: `List()` the
    /// container the type function `List` returns, `List().init()` and
    /// `Pool.init()` what `init` is declared to return. `None` unless every
    /// step leads to one function and one type.
    fn zig_built(
        &self,
        file: FileId,
        expr: &str,
        site: Option<u32>,
        depth: u8,
    ) -> Option<ZigTy> {
        if depth > MAX_DEPTH {
            return None;
        }
        let (callee, mut rest) = expr.split_once("()")?;
        let segs: Vec<String> = callee.split('.').map(str::to_string).collect();
        let (name, prefix) = segs.split_last()?;
        let own = prefix
            .is_empty()
            .then(|| self.zig_top.get(&file)?.get(name.as_str()))
            .flatten();
        let mut ty = if let Some(fns) = own {
            self.zig_result(fns, depth)?
        } else {
            // A function by an alias or a path: of a file, or of a type.
            let holder = if prefix.is_empty() {
                match self.zig_bind(file, name, site)? {
                    ZigBind::Alias(p) if p != name => {
                        return self.zig_built(
                            file,
                            &format!("{p}(){rest}"),
                            site,
                            depth + 1,
                        );
                    }
                    ZigBind::ImportMember(spec, m) => {
                        return match self.zig_target(file, spec) {
                            Target::File(g) => self.zig_built(
                                g,
                                &format!("{m}(){rest}"),
                                None,
                                depth + 1,
                            ),
                            Target::External(m) => Some(ZigTy::External(m)),
                            Target::Unknown => None,
                        };
                    }
                    _ => return None,
                }
            } else {
                match self.zig_walk(file, prefix, site, 0) {
                    Some((Target::File(g), _)) => ZigTy::File(g),
                    Some((Target::External(m), _)) => ZigTy::External(m),
                    Some((Target::Unknown, _)) => return None,
                    None => self.zig_type(file, prefix, site, site, depth + 1)?,
                }
            };
            match holder {
                // `pub const List = other.List;` in the file named.
                ZigTy::File(g)
                    if !self
                        .zig_top
                        .get(&g)
                        .is_some_and(|t| t.contains_key(name.as_str())) =>
                {
                    return self.zig_built(
                        g,
                        &format!("{name}(){rest}"),
                        None,
                        depth + 1,
                    );
                }
                h => self.zig_step(h, name, depth)?,
            }
        };
        while !rest.is_empty() {
            let (m, more) = rest.strip_prefix('.')?.split_once("()")?;
            ty = self.zig_step(ty, m, depth)?;
            rest = more;
        }
        Some(ty)
    }

    /// What calling the member `name` of `ty` builds.
    fn zig_step(&self, ty: ZigTy, name: &str, depth: u8) -> Option<ZigTy> {
        let fns = match ty {
            ZigTy::External(m) => return Some(ZigTy::External(m)),
            ZigTy::File(g) => self.zig_top.get(&g)?.get(name)?,
            ZigTy::Container(g, s, e) => self.zig_members.get(&(g, s, e))?.get(name)?,
        };
        self.zig_result(fns, depth)
    }

    /// The type a call of the one function `fns` holds gives.
    fn zig_result(&self, fns: &[CallableId], depth: u8) -> Option<ZigTy> {
        let [f] = fns else {
            return None;
        };
        let g = *self.zig_file_of.get(f)?;
        let &(at, _) = self.zig_spans.get(f)?;
        if self.zig_type_fns.contains(f) {
            let result = self.zig_type_results.get(f)?;
            if result.contains('(') {
                return self.zig_built(g, result, Some(at), depth + 1);
            }
            // The container written in the function carries its name.
            if let Some(spans) = self.zig_types.get(&g)?.get(result.as_str())
                && let Some(&(fs, fe)) = self.zig_spans.get(f)
                && let [(s, e)] = spans.as_slice()
                && fs <= *s
                && *e <= fe
            {
                return Some(ZigTy::Container(g, *s, *e));
            }
            let segs: Vec<String> = result.split('.').map(str::to_string).collect();
            return self.zig_type(g, &segs, Some(at), Some(at), depth + 1);
        }
        let ret = self.zig_returns.get(f)?;
        if ret.contains('(') {
            return self.zig_built(g, ret, Some(at), depth + 1);
        }
        let segs: Vec<String> = if ret == "@This" {
            vec!["@This()".to_string()]
        } else {
            ret.split('.').map(str::to_string).collect()
        };
        self.zig_type(g, &segs, Some(at), Some(at), depth + 1)
    }

    /// The container `rest` names inside `ty` (`Iter` of `List(u8).Iter`).
    fn zig_nested(&self, ty: ZigTy, rest: &[String], depth: u8) -> Option<ZigTy> {
        if rest.is_empty() {
            return Some(ty);
        }
        match ty {
            ZigTy::External(m) => Some(ZigTy::External(m)),
            ZigTy::File(g) => self.zig_type(g, rest, None, None, depth + 1),
            ZigTy::Container(g, s, e) => {
                let rest = rest.join(".");
                let types = self.zig_types.get(&g)?;
                self.zig_around
                    .get(&g)?
                    .iter()
                    .filter(|(_, s2, e2)| (*s2, *e2) == (s, e))
                    .find_map(|(n, _, _)| {
                        match types.get(format!("{n}.{rest}").as_str())?.as_slice() {
                            [(s, e)] => Some(ZigTy::Container(g, *s, *e)),
                            _ => None,
                        }
                    })
            }
        }
    }

    /// Follow `segs` from `file` through file-level bindings to the file
    /// (or dependency) they name, with the import that started the path.
    fn zig_walk(
        &self,
        file: FileId,
        segs: &[String],
        site: Option<u32>,
        depth: u8,
    ) -> Option<(Target, String)> {
        if depth > MAX_DEPTH {
            return None;
        }
        let (head, rest) = segs.split_first()?;
        match self.zig_bind(file, head, site)? {
            ZigBind::Alias(path) => {
                let mut expanded: Vec<String> =
                    path.split('.').map(str::to_string).collect();
                if expanded.first() == Some(head) {
                    return None;
                }
                expanded.extend(rest.iter().cloned());
                self.zig_walk(file, &expanded, site, depth + 1)
            }
            ZigBind::Instance(_) => None,
            ZigBind::Import(spec) => match self.zig_target(file, spec) {
                Target::File(g) if rest.is_empty() => {
                    Some((Target::File(g), spec.clone()))
                }
                Target::File(g) => self.zig_walk(g, rest, None, depth + 1),
                other => Some((other, spec.clone())),
            },
            ZigBind::ImportMember(spec, members) => match self.zig_target(file, spec) {
                Target::File(g) => {
                    let mut path: Vec<String> =
                        members.split('.').map(str::to_string).collect();
                    path.extend(rest.iter().cloned());
                    self.zig_walk(g, &path, None, depth + 1)
                }
                other => Some((other, spec.clone())),
            },
        }
    }
}

/// PHP: what the tree declares, by fully qualified name (lowercase: PHP
/// class and function names are case-insensitive).
#[derive(Debug, Default)]
pub(crate) struct PhpIndex {
    /// Lowercase FQNs of the tree's traits.
    traits: HashSet<String>,
    /// `(file, class FQN)` → the traits its body mixes in, as written.
    mixes: HashMap<(FileId, String), Vec<String>>,
    /// File → the file names its `require`/`include` statements name.
    requires: HashMap<FileId, Vec<String>>,
    /// File name → files of that name.
    by_basename: HashMap<String, Vec<FileId>>,
    /// The file each PHP callable is declared in.
    file_of: HashMap<CallableId, FileId>,
    /// Class / interface / trait / enum FQN → declaring files.
    classes: HashMap<String, Vec<FileId>>,
    /// Every declared namespace and each of its ancestors.
    namespaces: HashSet<String>,
    /// `(file, class FQN, lowercase method)` → callables.
    methods: HashMap<(FileId, String, String), Vec<CallableId>>,
    /// Function FQN → callables.
    functions: HashMap<String, Vec<CallableId>>,
    /// Lowercase simple names of every PHP function the tree declares.
    function_names: HashSet<String>,
    /// File → `(byte, namespace)`, in source order.
    file_ns: HashMap<FileId, Vec<(u32, String)>>,
    /// File → `use` table: lowercase alias → the FQNs it names, each with
    /// the span it is in scope in (`None`: the file; a `use` under one of
    /// several namespaces is that namespace's, `ImportRecord::scope`).
    uses: HashMap<FileId, HashMap<String, Vec<ScopedAlias>>>,
    /// `(file, class FQN)` → where the class is
    /// declared, and its declared bases as written there.
    bases: HashMap<(FileId, String), (u32, Vec<String>)>,
    /// Functions declared inside a conditional (`if (!function_exists(…))`
    /// fallbacks), WS14b.
    conditional: HashSet<CallableId>,
}

fn php_ns_at(ns: &[(u32, String)], byte: u32) -> &str {
    ns.iter()
        .rev()
        .find(|(b, _)| *b <= byte)
        .or(ns.first())
        .map_or("", |(_, n)| n.as_str())
}

/// The namespace the PHP code of `f` at `byte` is in (`""`: global).
pub(crate) fn php_namespace_at(f: &FileFacts, byte: u32) -> &str {
    let mut spaces = f.imports.iter().filter(|i| i.kind == "package");
    let first = spaces.clone().next();
    spaces
        .rfind(|i| i.site_byte <= byte)
        .or(first)
        .map_or("", |i| i.path.as_str())
}

/// The lowercase full name of the class `written` on `line` of `f`, read
/// through the `use`s in scope there and its namespace.
pub(crate) fn php_class_fqn(f: &FileFacts, line: u32, written: &str) -> String {
    if let Some(abs) = written.strip_prefix('\\') {
        return abs.to_ascii_lowercase();
    }
    let (head, rest) = match written.split_once('\\') {
        Some((h, r)) => (h, Some(r)),
        None => (written, None),
    };
    let above = |i: &&ImportRecord| i.site_line <= line;
    let used = f.imports.iter().filter(above).rfind(|i| {
        let path = i.path.trim();
        i.kind == "use"
            && match i.alias.trim() {
                "" => path.rsplit('\\').next().unwrap_or(path),
                a => a,
            }
            .eq_ignore_ascii_case(head)
    });
    if let Some(i) = used {
        let path = i.path.trim().trim_start_matches('\\');
        return php_join(path, rest.unwrap_or(""))
            .trim_end_matches('\\')
            .to_string();
    }
    let ns = f
        .imports
        .iter()
        .filter(above)
        .rfind(|i| i.kind == "package");
    php_join(ns.map_or("", |i| i.path.as_str()), written)
}

fn php_join(ns: &str, name: &str) -> String {
    let name = name.trim_start_matches('\\');
    if ns.is_empty() {
        name.to_ascii_lowercase()
    } else {
        format!("{ns}\\{name}").to_ascii_lowercase()
    }
}

impl PhpIndex {
    pub(crate) fn build(graph: &Graph, facts: &[FileFacts]) -> Self {
        let mut ix = PhpIndex::default();
        for f in facts.iter().filter(|f| f.language == "php") {
            let mut ns: Vec<(u32, String)> = Vec::new();
            let mut uses: HashMap<String, Vec<ScopedAlias>> = HashMap::new();
            for imp in &f.imports {
                let path = imp.path.trim().trim_start_matches('\\');
                match imp.kind.as_str() {
                    "package" => {
                        ns.push((imp.site_byte, path.to_string()));
                        let mut cut = path.to_ascii_lowercase();
                        while !cut.is_empty() {
                            ix.namespaces.insert(cut.clone());
                            match cut.rsplit_once('\\') {
                                Some((h, _)) => cut = h.to_string(),
                                None => break,
                            }
                        }
                    }
                    "use" if !path.is_empty() => {
                        let alias = if imp.alias.trim().is_empty() {
                            path.rsplit('\\').next().unwrap_or(path)
                        } else {
                            imp.alias.trim()
                        };
                        uses.entry(alias.to_ascii_lowercase())
                            .or_default()
                            .push((imp.scope, path.to_ascii_lowercase()));
                    }
                    _ => {}
                }
            }
            ix.traits
                .extend(f.php_traits.iter().map(|t| t.to_ascii_lowercase()));
            for (class, traits) in &f.php_mixes {
                ix.mixes
                    .insert((f.file, class.to_ascii_lowercase()), traits.clone());
            }
            for c in &f.classes {
                let files = ix
                    .classes
                    .entry(c.class_qn.to_ascii_lowercase())
                    .or_default();
                if !files.contains(&f.file) {
                    files.push(f.file);
                }
            }
            for d in &f.definitions {
                let Some((owner, _)) = d.qualified_name.split_once("::") else {
                    continue;
                };
                // A class with methods is declared whether or not the
                // plugin wrote its record.
                let fqn = php_join(php_ns_at(&ns, d.start_byte), owner);
                let files = ix.classes.entry(fqn.clone()).or_default();
                if !files.contains(&f.file) {
                    files.push(f.file);
                }
                if !d.base_types.is_empty() {
                    ix.bases
                        .entry((f.file, fqn))
                        .or_insert_with(|| (d.start_byte, d.base_types.clone()));
                }
            }
            for c in &f.classes {
                // A class with no method of its own (`class Mid extends
                // Base {}`) carries its bases only here. They are read
                // where the class is: below its namespace and the `use`s
                // above it.
                if !c.base_types.is_empty() {
                    let at = f
                        .imports
                        .iter()
                        .filter(|i| i.site_line <= c.line)
                        .map(|i| i.site_byte)
                        .max()
                        .unwrap_or(0);
                    ix.bases
                        .entry((f.file, c.class_qn.to_ascii_lowercase()))
                        .or_insert_with(|| (at, c.base_types.clone()));
                }
            }
            ix.file_ns.insert(f.file, ns);
            ix.uses.insert(f.file, uses);
            if let Some(n) = f.path.file_name() {
                ix.by_basename
                    .entry(n.to_string_lossy().into_owned())
                    .or_default()
                    .push(f.file);
            }
            let reqs: Vec<String> = f
                .imports
                .iter()
                .filter(|i| {
                    i.kind == "php-require"
                        || i.kind.starts_with("require")
                        || i.kind.starts_with("include")
                })
                .filter_map(|i| {
                    let t = i.path.trim().trim_end_matches(['\'', '"', ')', ';', ' ']);
                    let base = t.rsplit(['/', '\'', '"']).next()?.trim();
                    (!base.is_empty()).then(|| base.to_string())
                })
                .collect();
            if !reqs.is_empty() {
                ix.requires.insert(f.file, reqs);
            }
        }
        let mut ids: Vec<&cgg_core::graph::CallableNode> = graph
            .callables
            .values()
            .filter(|c| c.language == "php")
            .collect();
        ids.sort_by_key(|c| (c.file, c.start_byte, c.id));
        let conditional: HashSet<(FileId, u32)> = facts
            .iter()
            .filter(|f| f.language == "php")
            .flat_map(|f| {
                f.definitions
                    .iter()
                    .filter(|d| d.conditional)
                    .map(move |d| (f.file, d.start_byte))
            })
            .collect();
        for c in ids {
            if conditional.contains(&(c.file, c.start_byte)) {
                ix.conditional.insert(c.id);
            }
            ix.file_of.insert(c.id, c.file);
            let ns = ix
                .file_ns
                .get(&c.file)
                .map_or("", |v| php_ns_at(v, c.start_byte));
            match c.qualified_name.split_once("::") {
                Some((owner, m)) => ix
                    .methods
                    .entry((c.file, php_join(ns, owner), m.to_ascii_lowercase()))
                    .or_default()
                    .push(c.id),
                None => {
                    ix.functions
                        .entry(php_join(ns, &c.simple_name))
                        .or_default()
                        .push(c.id);
                    ix.function_names.insert(c.simple_name.to_ascii_lowercase());
                }
            }
        }
        ix
    }

    /// Definitions found under one name, narrowed when they are copies in
    /// several files (a stub file re-declaring a library's functions for
    /// a boot path): the copy the caller's own file, or the files its
    /// `require`/`include` chain reaches, declares. Copies the chain
    /// cannot tell apart bind nothing ([`Scoped::Ambiguous`]).
    fn one_copy(&self, from: FileId, ids: Vec<CallableId>) -> Scoped {
        let mut files: Vec<FileId> = Vec::new();
        for c in &ids {
            if let Some(f) = self.file_of.get(c)
                && !files.contains(f)
            {
                files.push(*f);
            }
        }
        if files.len() <= 1 {
            let certain = ids.len() == 1;
            return Scoped::Bound { cids: ids, certain };
        }
        // The caller's include closure (its own file first).
        let mut seen: Vec<FileId> = vec![from];
        let mut frontier = vec![from];
        for _ in 0..8 {
            let mut next = Vec::new();
            for f in frontier {
                for base in self.requires.get(&f).into_iter().flatten() {
                    for g in self.by_basename.get(base).into_iter().flatten() {
                        if !seen.contains(g) {
                            seen.push(*g);
                            next.push(*g);
                        }
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        let reached: Vec<FileId> =
            files.iter().copied().filter(|f| seen.contains(f)).collect();
        match reached.as_slice() {
            [one] => {
                let cids: Vec<CallableId> = ids
                    .into_iter()
                    .filter(|c| self.file_of.get(c) == Some(one))
                    .collect();
                let certain = cids.len() == 1;
                Scoped::Bound { cids, certain }
            }
            // The chain does not decide (WS14b): a definition declared in
            // a conditional (`if (!function_exists('f'))`) is a fallback
            // that exists only when no other one is loaded. With exactly
            // one unconditional definition left among the candidates, that
            // one is the function — a guess at the loading order, so not
            // certain.
            pool => {
                let pool: &[FileId] = if pool.is_empty() { &files } else { pool };
                let firm: Vec<CallableId> = ids
                    .into_iter()
                    .filter(|c| {
                        !self.conditional.contains(c)
                            && self.file_of.get(c).is_some_and(|f| pool.contains(f))
                    })
                    .collect();
                match firm.as_slice() {
                    [_] => Scoped::Bound {
                        cids: firm,
                        certain: false,
                    },
                    _ => Scoped::Ambiguous,
                }
            }
        }
    }

    /// The FQN a lowercase `use` alias names in `file` at `byte`: the
    /// `use` in scope there, else the file's last.
    fn use_at(&self, file: FileId, byte: u32, alias: &str) -> Option<&String> {
        visible_alias(self.uses.get(&file)?.get(alias)?, byte)
    }

    /// A class name as written in `file` at `byte`, made fully qualified
    /// through the file's namespace and `use` table.
    fn class_fqn(&self, file: FileId, byte: u32, name: &str) -> String {
        if let Some(abs) = name.strip_prefix('\\') {
            return abs.to_ascii_lowercase();
        }
        // `namespace\f()`: relative to the current namespace, no `use`.
        if name
            .get(..10)
            .is_some_and(|h| h.eq_ignore_ascii_case("namespace\\"))
        {
            return self.own_class(file, byte, &name[10..]);
        }
        let (head, rest) = match name.split_once('\\') {
            Some((h, r)) => (h, Some(r)),
            None => (name, None),
        };
        if let Some(target) = self.use_at(file, byte, &head.to_ascii_lowercase()) {
            return match rest {
                Some(r) => format!("{target}\\{}", r.to_ascii_lowercase()),
                None => target.clone(),
            };
        }
        let ns = self.file_ns.get(&file).map_or("", |v| php_ns_at(v, byte));
        php_join(ns, name)
    }

    /// The FQN of the class `owner` the code at `byte` is written in.
    fn own_class(&self, file: FileId, byte: u32, owner: &str) -> String {
        php_join(
            self.file_ns.get(&file).map_or("", |v| php_ns_at(v, byte)),
            owner,
        )
    }

    /// Whether a fully qualified name lies in a namespace the tree
    /// declares (or is a global name, which any file may declare).
    fn in_tree_namespace(&self, fqn: &str) -> bool {
        match fqn.rsplit_once('\\') {
            Some((ns, _)) => self.namespaces.contains(ns),
            None => true,
        }
    }

    /// `method` of the class `fqn`, walking its bases (`depth` levels).
    fn class_method(&self, fqn: &str, method: &str, depth: u8) -> ClassLookup {
        if depth > 8 {
            return ClassLookup::Unknown;
        }
        let Some(files) = self.classes.get(fqn) else {
            return if self.in_tree_namespace(fqn) {
                ClassLookup::Unknown
            } else {
                ClassLookup::External
            };
        };
        let mut found: Vec<CallableId> = Vec::new();
        for f in files {
            if let Some(ids) =
                self.methods
                    .get(&(*f, fqn.to_string(), method.to_ascii_lowercase()))
            {
                found.extend(ids.iter().copied());
            }
        }
        if !found.is_empty() {
            return ClassLookup::Found(found, files.len() == 1);
        }
        // Inherited: the first trait or base that provides it. PHP reads
        // the traits a class uses before the class it extends, and that
        // before its interfaces, so the first one is certain unless one
        // read before it is not known in full (a dependency's class or
        // trait), or a second trait provides the method too (`insteadof`
        // chooses). A base the tree does not declare settles the call only
        // when no other one provides the method.
        let mut external = false;
        for f in files {
            let key = (*f, fqn.to_string());
            let Some((at, bases)) = self.bases.get(&key) else {
                continue;
            };
            let mixes = self.mixes.get(&key).map_or(&[][..], Vec::as_slice);
            let mut open = files.len() > 1;
            let mut found: Option<(Vec<CallableId>, bool)> = None;
            let (traits, others): (Vec<&String>, Vec<&String>) =
                bases.iter().partition(|b| mixes.contains(b));
            let used = traits.len();
            for (i, base) in traits.into_iter().chain(others).enumerate() {
                if found.is_some() && i >= used {
                    break;
                }
                let base = self.class_fqn(*f, *at, base);
                match self.class_method(&base, method, depth + 1) {
                    ClassLookup::Found(ids, sure) => {
                        found = match found {
                            Some((first, _)) => Some((first, false)),
                            None => Some((ids, sure && !open)),
                        };
                    }
                    ClassLookup::External => (external, open) = (true, true),
                    // A global class no file declares (`extends \Exception`)
                    // is PHP's or a dependency's.
                    ClassLookup::Unknown if !self.classes.contains_key(&base) => {
                        (external, open) = (external | !base.contains('\\'), true);
                    }
                    ClassLookup::Unknown => {}
                }
            }
            if let Some((ids, sure)) = found {
                return ClassLookup::Found(ids, sure);
            }
        }
        if external {
            return ClassLookup::External;
        }
        ClassLookup::Unknown
    }

    /// The FQN of the class a PHP method belongs to.
    pub(crate) fn owner_fqn(&self, n: &cgg_core::graph::CallableNode) -> Option<String> {
        let (owner, _) = n.qualified_name.split_once("::")?;
        Some(self.own_class(n.file, n.start_byte, owner))
    }

    /// Whether a call on the calling object from `caller`, bound to
    /// `callee`, runs `over` when the object is of `over`'s class: that
    /// class derives from the calling one, by the namespaces and `use`s
    /// that wrote its bases, and `callee` can be overridden. A `private`
    /// method is the calling class's own whatever the object is, except a
    /// trait's, which the class using the trait replaces with its own.
    pub(crate) fn overrides(
        &self,
        caller: &cgg_core::graph::CallableNode,
        callee: &cgg_core::graph::CallableNode,
        over: &cgg_core::graph::CallableNode,
    ) -> bool {
        let is = |n: &cgg_core::graph::CallableNode, word: &str| {
            n.signature_hint
                .split('(')
                .next()
                .unwrap_or("")
                .split_whitespace()
                .any(|w| w.eq_ignore_ascii_case(word))
        };
        let (Some(own), Some(at), Some(sub)) = (
            self.owner_fqn(caller),
            self.owner_fqn(callee),
            self.owner_fqn(over),
        ) else {
            return false;
        };
        if is(callee, "private") {
            return own == at
                && self.traits.contains(&own)
                && self.base_fqns(&sub).contains(&own);
        }
        // `final` binds the classes below, not the one using the trait.
        if is(callee, "final") && !self.traits.contains(&at) {
            return false;
        }
        let mut seen: HashSet<String> = HashSet::from([sub.clone()]);
        let mut frontier = vec![sub];
        for _ in 0..8 {
            let mut next = Vec::new();
            for c in frontier {
                for b in self.base_fqns(&c) {
                    if b == own {
                        return true;
                    }
                    if seen.insert(b.clone()) {
                        next.push(b);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        false
    }

    /// The bases and traits the class `fqn` names, fully qualified.
    fn base_fqns(&self, fqn: &str) -> Vec<String> {
        let mut out = Vec::new();
        for f in self.classes.get(fqn).into_iter().flatten() {
            if let Some((at, bases)) = self.bases.get(&(*f, fqn.to_string())) {
                out.extend(bases.iter().map(|b| self.class_fqn(*f, *at, b)));
            }
        }
        out
    }

    /// Namespace-scoped resolution of one PHP call. `None`: not a call
    /// this pass judges.
    pub(crate) fn resolve(
        &self,
        file: FileId,
        r: &RefRecord,
        caller_qn: Option<&str>,
    ) -> Option<Scoped> {
        let rh = r.receiver_hint.trim();
        if rh.is_empty() {
            if r.dot_call {
                return None;
            }
            // `f()`: a `use function` import, else the namespace's own
            // `f`, else the global one.
            let ns = self
                .file_ns
                .get(&file)
                .map_or("", |v| php_ns_at(v, r.site_byte));
            let lower = r.name.to_ascii_lowercase();
            let mut tries: Vec<String> = Vec::new();
            if let Some(t) = self.use_at(file, r.site_byte, &lower) {
                tries.push(t.clone());
            }
            if r.name.starts_with('\\') || r.name.contains('\\') {
                tries.push(self.class_fqn(file, r.site_byte, &r.name));
            } else {
                tries.push(php_join(ns, &r.name));
                tries.push(lower.clone());
            }
            for t in &tries {
                if let Some(ids) = self.functions.get(t) {
                    return Some(self.one_copy(file, ids.clone()));
                }
            }
            // A function the tree declares only in other namespaces is
            // not this call's: a builtin or a dependency's.
            return self
                .function_names
                .contains(lower.trim_start_matches('\\'))
                .then(|| Scoped::External(tries.last().cloned().unwrap_or(lower)));
        }
        let lower = rh.to_ascii_lowercase();
        let fqn = match lower.as_str() {
            // `parent::m()`: the calling class's base.
            "parent" => {
                let (owner, _) = caller_qn?.split_once("::")?;
                let base = self
                    .bases
                    .get(&(file, self.own_class(file, r.site_byte, owner)))?
                    .1
                    .first()?;
                self.class_fqn(file, r.site_byte, base)
            }
            // `$this->m()`, `self::m()`, `static::m()`: the calling class's
            // method, or one it inherits or a trait mixes in; through a
            // dependency's base, external (WS8).
            "this" | "self" | "static" => {
                let (owner, _) = caller_qn?.split_once("::")?;
                let fqn = self.own_class(file, r.site_byte, owner);
                return match self.class_method(&fqn, &r.name, 0) {
                    ClassLookup::Found(cids, certain) => {
                        Some(match self.one_copy(file, cids) {
                            Scoped::Bound { cids, certain: c } => Scoped::Bound {
                                cids,
                                certain: c && certain,
                            },
                            other => other,
                        })
                    }
                    ClassLookup::External => Some(Scoped::External(fqn)),
                    // Undecided: `static::m()` binds late, to a subclass's
                    // `m`, and keeps the readings it had; `$this->m()` is
                    // left unbound rather than matched by name.
                    ClassLookup::Unknown if lower == "this" => Some(Scoped::Ambiguous),
                    ClassLookup::Unknown => None,
                };
            }
            _ if rh.starts_with('$')
                || !rh
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '\\') =>
            {
                return None;
            }
            _ => self.class_fqn(file, r.site_byte, rh),
        };
        match self.class_method(&fqn, &r.name, 0) {
            ClassLookup::Found(cids, certain) => Some(match self.one_copy(file, cids) {
                Scoped::Bound { cids, certain: c } => Scoped::Bound {
                    cids,
                    certain: c && certain,
                },
                other => other,
            }),
            ClassLookup::External => Some(Scoped::External(fqn)),
            // A class the file names itself (`use Mockery as m;`, `\Foo`)
            // and no file declares: its method is no other class's.
            ClassLookup::Unknown
                if !self.classes.contains_key(&fqn)
                    && (rh.starts_with('\\')
                        || self
                            .use_at(
                                file,
                                r.site_byte,
                                lower.split('\\').next().unwrap_or(&lower),
                            )
                            .is_some()) =>
            {
                Some(Scoped::External(fqn))
            }
            ClassLookup::Unknown => None,
        }
    }
}

/// What a class-method lookup found.
enum ClassLookup {
    Found(Vec<CallableId>, bool),
    /// The class (or the base the method must come from) is a
    /// dependency's.
    External,
    /// Not decided here.
    Unknown,
}

/// One Scala import (`a.b.X`, `a.b.X` as `Y`, `a.b._`, `a.b.*`) into the
/// file's table.
fn scala_import(imp: &ImportRecord, im: &mut ScalaImports) {
    let path = imp.path.trim();
    if !imp.alias.is_empty() {
        im.exact.insert(imp.alias.clone(), path.to_string());
        return;
    }
    if let Some(prefix) = path.strip_suffix("._").or_else(|| path.strip_suffix(".*")) {
        im.wild.push(prefix.to_string());
        return;
    }
    if let Some((_, last)) = path.rsplit_once('.') {
        im.exact.insert(last.to_string(), path.to_string());
    }
}

/// How many names one Zig receiver may be followed through.
const ZIG_FUEL: u32 = 200;

/// `std.mem.Allocator`'s functions that return the type they are handed.
const ZIG_ALLOCATES: &[&str] = &[
    "create",
    "alloc",
    "alignedAlloc",
    "allocSentinel",
    "allocWithOptions",
];

/// Methods of a standard library value that give another one of its own.
const ZIG_SAME_LIBRARY: &[&str] = &[
    "allocator",
    "iterator",
    "keyIterator",
    "valueIterator",
    "reader",
    "writer",
];

/// Zig names types, and functions returning one, in capitals.
fn zig_type_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase())
}

/// One step of a [`cgg_core::ZigSite`]: `name`, `name(args)`, `name!`.
#[derive(Clone, Copy)]
struct ZigSeg<'e> {
    name: &'e str,
    args: Option<&'e str>,
    instance: bool,
}

fn zig_segments(expr: &str) -> impl Iterator<Item = ZigSeg<'_>> {
    expr.split('.').filter(|s| !s.is_empty()).map(|s| {
        let (s, instance) = match s.strip_suffix('!') {
            Some(s) => (s, true),
            None => (s, false),
        };
        let (name, args) = match s.split_once('(') {
            Some((n, a)) => (n, Some(a.trim_end_matches(')'))),
            None => (s, None),
        };
        ZigSeg {
            name,
            args,
            instance,
        }
    })
}

/// `List(u8).init(x)` → `List().init()`: the calls of a type expression
/// without their arguments, behind `*`, `?` and `const`. `None` when it
/// holds anything but names, dots and calls.
fn zig_shape(expr: &str) -> Option<String> {
    let mut t = expr.trim();
    while let Some(n) = t
        .strip_prefix(['?', '*'])
        .or_else(|| t.strip_prefix("const "))
    {
        t = n.trim_start();
    }
    let mut out = String::new();
    let mut depth = 0u32;
    for c in t.chars() {
        match c {
            '(' => {
                if depth == 0 {
                    out.push_str("()");
                }
                depth += 1;
            }
            ')' => depth = depth.checked_sub(1)?,
            _ if depth > 0 => {}
            c if c.is_alphanumeric() || c == '_' || c == '.' => out.push(c),
            _ => return None,
        }
    }
    (depth == 0 && !out.is_empty()).then_some(out)
}

/// A Zig function's declared return type from its signature (`pub fn
/// init(a: u8) !?*IO` → `IO`, `… @This()` → `@This`): `None` unless it
/// is a plain name or path.
fn zig_return_type(sig: &str) -> Option<String> {
    let open = sig.find('(')?;
    let mut depth = 0i32;
    let mut close = None;
    for (i, ch) in sig[open..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + i);
                    break;
                }
            }
            _ => {}
        }
    }
    let rest = sig[close? + 1..].trim().trim_end_matches('{').trim();
    let mut t = rest;
    // `callconv(.c) T`, `align(4) T`, `linksection(".text") T`.
    while let Some((word, _)) = t.split_once('(')
        && matches!(
            word.trim(),
            "callconv" | "align" | "linksection" | "addrspace"
        )
    {
        let mut depth = 0i32;
        let end = t.char_indices().find(|&(_, c)| {
            depth += i32::from(c == '(') - i32::from(c == ')');
            c == ')' && depth == 0
        })?;
        t = t[end.0 + 1..].trim_start();
    }
    t = t.rsplit('!').next().unwrap_or(t).trim();
    let mut many = false;
    loop {
        let next = t
            .strip_prefix('?')
            .or_else(|| t.strip_prefix('*'))
            .or_else(|| t.strip_prefix("const "))
            .or_else(|| {
                // `[]T`, `[4]T`: what one of them is.
                let inner = t.strip_prefix('[')?.split_once(']')?.1;
                many = true;
                Some(inner)
            });
        match next {
            Some(n) => t = n.trim_start(),
            None => break,
        }
    }
    // `[]const u8`
    if many
        && !t
            .rsplit('.')
            .next()
            .is_some_and(|l| l.starts_with(|c: char| c.is_ascii_uppercase()))
    {
        return None;
    }
    if t == "@This()" {
        return Some("@This".to_string());
    }
    let plain = !t.is_empty()
        && t.split('.')
            .all(|s| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_'));
    // `!Tables(Elem)`: an instance of a type function.
    if !plain {
        return zig_shape(t).filter(|e| e.ends_with(')'));
    }
    (!matches!(t, "void" | "type" | "bool" | "noreturn" | "anytype"))
        .then(|| t.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scala_extension_says_the_type_it_takes() {
        let of = |h: &str| match extension_of(h) {
            ExtensionOf::Any => "any".to_string(),
            ExtensionOf::Type(t) => t,
            ExtensionOf::Unread => "unread".to_string(),
        };
        for (header, takes) in [
            ("(i: Int)", "Int"),
            ("[T <: Shape](private val s: T) extends AnyVal", "Shape"),
            ("[A](a: A)", "any"),
            ("[K, V](r: a.Rdd[(K, V)])(implicit o: Ordering[K])", "a.Rdd"),
            ("(using c: Ctx)(q: Q)", "Q"),
            ("(x: => Db)", "Db"),
            ("[T: Numeric](x: T)", "unread"),
            ("(x: A with B)", "unread"),
            ("(f: Int => Int)", "unread"),
            ("()", "unread"),
        ] {
            assert_eq!(of(header), takes, "{header}");
        }
    }

    #[test]
    fn scala_numbers_widen_one_way() {
        assert!(scala_widens("Int", "Long") && scala_widens("Char", "Int"));
        assert!(!scala_widens("Long", "Int") && !scala_widens("Int", "Int"));
        assert!(!scala_widens("Byte", "Char") && !scala_widens("String", "Int"));
    }

    /// WS14b: a Zig function's declared return type, peeled to the type a
    /// receiver it initializes has; anything else is no type.
    #[test]
    fn zig_return_types_are_peeled() {
        assert_eq!(
            zig_return_type("pub fn init(n: u32) !IO").as_deref(),
            Some("IO")
        );
        assert_eq!(
            zig_return_type("fn mul(a: Fe) callconv(.@\"inline\") align(f(4)) !Fe")
                .as_deref(),
            Some("Fe")
        );
        assert_eq!(
            zig_return_type("fn a(self: *T) ?*const x.Surface").as_deref(),
            Some("x.Surface")
        );
        assert_eq!(
            zig_return_type("fn b(f: fn () void) E!*Self").as_deref(),
            Some("Self")
        );
        assert_eq!(zig_return_type("fn c() @This()").as_deref(), Some("@This"));
        assert_eq!(zig_return_type("fn d() void"), None);
        assert_eq!(
            zig_return_type("fn g(s: *Self) !m.List(u8, f(1))").as_deref(),
            Some("m.List()")
        );
        assert_eq!(zig_return_type("fn e() []const u8"), None);
        assert_eq!(zig_return_type("fn f(comptime T: type) type"), None);
    }
}
