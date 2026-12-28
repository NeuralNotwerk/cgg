//! `--externals`: which in-tree callable each callback hand-off names.
//!
//! `cgg_lang::externals` records every argument of a call that may hand
//! a callable over (`hub.register(on_tick)`, `bus.on('x',
//! handlers.onTick)`, `.layer(from_fn(log_request::log_requests))`) as
//! a [`ExternalUseKind::CallbackArg`]. This pass says which callable each
//! one names, with the resolver's own machinery, and nothing else:
//!
//! * every record is first read as the value reference it is, through
//!   [`crate::value_refs::prune`] — a name a parameter or local in scope
//!   binds (whatever the file imports), a field or property, a name no
//!   callable of the language carries is data, not a callable, and names
//!   nothing; so is a property or getter, whose reading is its value,
//!   and a constructor named by its class (`typeid(T)`), which is a type
//!   unless written as a constructor reference (`T::new`, Kotlin `::T`);
//! * a bare name the file defines is the file's one callable of that
//!   name (several are not guessed at); a member of the object itself
//!   (`self.m`, `this::m`) is the one callable of that name owned by a
//!   class enclosing the site, or an inherited member, never a free
//!   function of that name;
//! * anything else — a name an import binds, a path through a module,
//!   package or type — is bound only where the resolver binds it to
//!   exactly one callable with certainty: the module-scoped lookup
//!   ([`crate::modules::FileModules`]) for Python, JS/TS, Go and Lua
//!   (which alone judges a name their imports bind), and otherwise a
//!   `high` edge of [`crate::cross_file`], run over the hand-off records
//!   alone.
//!
//! Every fact's references are swapped out for the hand-off records while
//! this runs and restored before it returns; it adds no edge to the graph
//! and writes no audit record.

use std::collections::{HashMap, HashSet};

use cgg_core::externals::ExternalUseKind;
use cgg_core::graph::{CallableKind, CallableNode, Confidence, Graph};
use cgg_core::ids::{CallableId, FileId};
use cgg_core::{FileFacts, RefRecord};

/// The `form`s `cgg_lang::externals` writes on a hand-off record (kept
/// literal: this crate does not depend on `cgg-lang`).
const FORM_BARE: &str = "callback-argument";
const FORM_OWN: &str = "callback-member";
const FORM_PATH: &str = "callback-path";
const FORM_NEW: &str = "callback-constructor";
/// What opens the class of an own-member record in a class with no name.
const AT_METHOD: char = '@';

/// Languages whose module-scoped lookup [`crate::modules::FileModules`]
/// judges: a hand-off through one of their imports is bound there, at
/// module level as well as inside a function.
const MODULE_LANGS: &[&str] = &["python", "javascript", "typescript", "go", "lua"];

/// Languages whose bare names reach the members of a class enclosing the
/// site (`Register(Go)` inside a C# class names its own `Go`). Elsewhere a
/// method is never named bare (Python, JS/TS, Go, Rust, Lua, PHP strings).
const CLASS_SCOPE_LANGS: &[&str] = &[
    "csharp", "swift", "dart", "scala", "cpp", "kotlin", "solidity",
];

/// What the scoping of a bare name reads off one file: the names it is
/// importable under and the classes it declares.
#[derive(Default)]
struct FileScope {
    packages: Vec<String>,
    classes: HashSet<String>,
}

impl FileScope {
    fn of(f: &FileFacts) -> Self {
        FileScope {
            packages: f.packages.clone(),
            classes: f.classes.iter().map(|c| c.class_qn.clone()).collect(),
        }
    }
}

/// A property or getter: naming one reads its value (`self.xyxy`, a
/// Python `@property`), which is not handing the callable over.
fn is_property(c: &CallableNode) -> bool {
    c.kind == CallableKind::Property
        || accessor_signature(c)
        || reads_without_arguments(c)
        || (c.language == "python"
            && c.attributes.iter().any(|a| {
                let a = a.trim_start_matches('@');
                let a = a.split('(').next().unwrap_or(a);
                a.ends_with("property")
                    || a.ends_with(".setter")
                    || a.ends_with(".getter")
                    || a.ends_with(".deleter")
            }))
}

/// A getter or setter declared with the accessor keyword before its name
/// (Dart `T get x`, JS/TS `get x()`, Groovy and Kotlin alike): naming it
/// reads its value.
fn accessor_signature(c: &CallableNode) -> bool {
    let mut prev = "";
    for word in c
        .signature_hint
        .split(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '$'))
        .filter(|w| !w.is_empty())
    {
        if word == c.simple_name {
            return matches!(prev, "get" | "set");
        }
        prev = word;
    }
    false
}

/// A Scala method with no parameter list (`def size: Int`): named, it is
/// called (`this.toArray`, `tabulate(size)`), never handed over. One with
/// an empty list (`def run(): Unit`) is eta-expanded where a function is
/// expected, so it stays.
fn reads_without_arguments(c: &CallableNode) -> bool {
    if c.language != "scala" {
        return false;
    }
    let sig = c.signature_hint.as_str();
    let Some(at) = sig
        .match_indices(c.simple_name.as_str())
        .map(|(i, _)| i + c.simple_name.len())
        .find(|&end| {
            !sig[end..]
                .chars()
                .next()
                .is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
        })
    else {
        return false;
    };
    let mut rest = sig[at..].trim_start();
    // Type parameters: `def f[T](x: T)`.
    if rest.starts_with('[') {
        let mut depth = 0usize;
        let mut end = rest.len();
        for (i, ch) in rest.char_indices() {
            match ch {
                '[' => depth += 1,
                ']' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        end = i + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        rest = rest[end..].trim_start();
    }
    !rest.starts_with('(')
}

/// Whether a hand-off written as `form` naming `name` can be `t`: never a
/// property; a constructor only through a constructor reference, or
/// where the constructor has a name of its own (`X.__init__`) — a class
/// name alone is a type (`typeid(T)`, `EXPECT_THROW(…, E)`, `nameof(T)`).
/// A method named like its class is a constructor (Dart's `W::W`).
fn fits(form: Form, name: &str, t: &CallableNode) -> bool {
    if t.simple_name != name || is_property(t) {
        return false;
    }
    // A misparse naming a function after a C type (`void`).
    if matches!(t.language.as_str(), "c" | "cpp" | "objc")
        && cgg_core::stdlib::C_TYPE_NAMES.contains(&name)
    {
        return false;
    }
    let named_like_class = container(t)
        .and_then(|c| {
            c.rsplit(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                .next()
        })
        .is_some_and(|class| class == t.simple_name);
    let ctor = t.kind == CallableKind::Constructor
        || (t.kind == CallableKind::Method && named_like_class);
    if form == Form::New {
        return ctor;
    }
    !ctor || !named_like_class
}

/// A qualified name with `::`, `\\` and `/` separators read as `.`.
fn dotted(q: &str) -> String {
    q.trim_start_matches(['\\', ':'])
        .replace("::", ".")
        .replace(['\\', '/'], ".")
}

/// Whether an import of `f` binds `name` at `site` (the names
/// [`crate::scope::FileLocals`] reads off an import's alias list).
fn import_binds(f: &FileFacts, name: &str, site: u32) -> bool {
    f.imports.iter().any(|imp| {
        imp.visible_at(site)
            && imp.alias.split(',').any(|item| {
                let item = item.trim();
                item.rsplit_once(" as ").map_or(item, |(_, a)| a.trim()) == name
            })
    })
}

/// What `c`'s qualified name holds before its simple name (`app.main` of
/// `app.main.helper`, `Demo.Svc` of `Demo.Svc.Go`, empty for a bare
/// `onTick`); `None` when the qualified name does not end in it.
fn container(c: &CallableNode) -> Option<&str> {
    let head = c.qualified_name.strip_suffix(c.simple_name.as_str())?;
    if !head.is_empty()
        && !head.ends_with(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
    {
        return None;
    }
    Some(
        head.trim_end_matches(|ch: char| {
            !(ch.is_alphanumeric() || ch == '_' || ch == '>')
        }),
    )
}

/// Whether the qualified name `qn` lies within the scope `scope`.
fn within(qn: &str, scope: &str) -> bool {
    scope.is_empty()
        || qn == scope
        || qn.strip_prefix(scope).is_some_and(|rest| {
            rest.starts_with(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
        })
}

/// A class member: by its kind, or by its container being one of the
/// file's classes (a Python method the plugin reads as a function); never
/// a function of a package (a Kotlin top-level function).
fn is_member(c: &CallableNode, scope_of: &FileScope) -> bool {
    // A method with no owner in its name is no member of anything: a
    // C# local function of the file's top-level statements, which the
    // plugin reads as a method (`void OnTick(int e) {…}` beside
    // `hub.Register(OnTick)`).
    let Some(k) = container(c).filter(|k| !k.is_empty()) else {
        return false;
    };
    (matches!(
        c.kind,
        CallableKind::Method
            | CallableKind::Constructor
            | CallableKind::Destructor
            | CallableKind::Property
    ) || scope_of.classes.contains(k))
        && !scope_of.packages.iter().any(|p| p == k)
}

/// Whether `this.m` can name `c`: something a class or object holds, never
/// a free function of the same name (`this.onTick`, a field that a base
/// class in another file declares).
fn is_own_member(c: &CallableNode, scope_of: &FileScope) -> bool {
    is_member(c, scope_of)
        || (c.language != "python"
            && container(c).is_some_and(|k| {
                !k.is_empty() && !scope_of.packages.iter().any(|p| p == k)
            }))
}

/// A container's last segment: the class name a qualified container
/// (`pkg.Outer.Inner`, `ns::T`) ends with.
fn last_segment(q: &str) -> &str {
    q.rsplit(['.', ':', '/', '#', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(q)
}

/// Whether a bare name at `site` of this file can name `t`, one of the
/// file's callables, by the language's scoping: a member only from inside
/// its own class, and only where class bodies are scopes; anything else
/// from inside the scope that declares it, or, outside every callable,
/// when no other callable holds it.
fn visible_bare(
    t: &CallableNode,
    site: u32,
    class: Option<&str>,
    own: &[&CallableNode],
    scope_of: &FileScope,
) -> bool {
    let enclosing: Vec<&&CallableNode> = own
        .iter()
        .filter(|c| c.start_byte <= site && site < c.end_byte)
        .collect();
    let nested = || {
        own.iter().any(|c| {
            c.id != t.id
                && c.start_byte <= t.start_byte
                && t.end_byte <= c.end_byte
                && (c.start_byte, c.end_byte) != (t.start_byte, t.end_byte)
        })
    };
    let Some(scope) = container(t) else {
        // A callable named by itself alone: from a top-level site, when no
        // other callable holds it and it is no member of a class the
        // qualified name leaves out (a JS anonymous class's method).
        return enclosing.is_empty()
            && !matches!(
                t.kind,
                CallableKind::Method
                    | CallableKind::Constructor
                    | CallableKind::Destructor
                    | CallableKind::Property
            )
            && !nested();
    };
    if is_member(t, scope_of) {
        return CLASS_SCOPE_LANGS.contains(&t.language.as_str())
            && (enclosing.iter().any(|e| within(&e.qualified_name, scope))
                || (enclosing.is_empty() && class == Some(last_segment(scope))));
    }
    if enclosing.is_empty() {
        return !nested();
    }
    enclosing.iter().any(|e| within(&e.qualified_name, scope))
}

/// The callable each hand-off argument names, keyed by the argument's
/// file and first byte (`ExternalUse::site_byte`).
#[derive(Debug, Default)]
pub struct HandoffBindings {
    by_site: HashMap<(FileId, u32), CallableId>,
}

impl HandoffBindings {
    /// The callable the argument at `byte` of `file` hands over.
    pub fn get(&self, file: FileId, byte: u32) -> Option<CallableId> {
        self.by_site.get(&(file, byte)).copied()
    }

    pub fn len(&self) -> usize {
        self.by_site.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_site.is_empty()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Bare,
    Own,
    Path,
    /// A constructor reference (`T::new`, Kotlin `::T`), named by its
    /// class.
    New,
}

/// A hand-off record as the value reference it is.
fn record(
    lang: &str,
    form: Form,
    name: &str,
    qualifier: &str,
    line: u32,
    byte: u32,
) -> RefRecord {
    let receiver_hint = match form {
        Form::Bare | Form::New => String::new(),
        // Only its being a receiver matters (`value_refs::prune` reads a
        // member of the object itself as no bare name).
        Form::Own => if matches!(lang, "python" | "swift" | "rust") {
            "self"
        } else {
            "this"
        }
        .to_string(),
        Form::Path => qualifier.to_string(),
    };
    RefRecord {
        name: name.to_string(),
        path_receiver: form == Form::Path
            && matches!(lang, "rust" | "cpp")
            && !qualifier.is_empty(),
        receiver_hint,
        site_line: line,
        site_byte: byte,
        // A constructor reference reads as the construction it stands
        // for (`new T()`, Kotlin `T()`), which the resolver binds to the
        // constructor, and a member through the object itself as the call
        // `this.m()`, which reaches an inherited member through the base
        // chain (as a value it is never certain); every other record as a
        // value.
        value_ref: !matches!(form, Form::New | Form::Own),
        ..Default::default()
    }
}

/// Bind every hand-off of the run. Free on a run with none.
pub fn bind(
    graph: &Graph,
    facts: &mut [FileFacts],
    def_ids: &crate::intra_file::DefIdMap,
    fanout_cap: usize,
    components: &crate::components::ComponentRoots,
) -> HandoffBindings {
    let mut out = HandoffBindings::default();
    let has_any = |f: &FileFacts| {
        f.external_uses
            .iter()
            .any(|u| u.kind == ExternalUseKind::CallbackArg)
    };
    if !facts.iter().any(has_any) {
        return out;
    }
    let _s = cgg_core::profile::span("post::externals::handoffs");
    // Each file's records stand in for its references while this runs.
    let mut saved: Vec<Vec<RefRecord>> = Vec::with_capacity(facts.len());
    // What was settled of a call goes by its place among the references.
    let mut settled = Vec::with_capacity(facts.len());
    let mut forms: HashMap<(FileId, u32), Form> = HashMap::new();
    // The class whose body holds a bare or own-member hand-off, by the
    // tree (`ExternalUse::alias`), for a site outside every callable.
    let mut class_of: HashMap<(FileId, u32), String> = HashMap::new();
    for f in facts.iter_mut() {
        let lang = f.language.clone();
        let mut synth: Vec<RefRecord> = Vec::new();
        for u in f
            .external_uses
            .iter()
            .filter(|u| u.kind == ExternalUseKind::CallbackArg)
        {
            let form = match u.form.as_str() {
                FORM_BARE => Form::Bare,
                FORM_OWN => Form::Own,
                FORM_PATH => Form::Path,
                FORM_NEW => Form::New,
                _ => continue,
            };
            if forms.insert((f.file, u.site_byte), form).is_some() {
                continue;
            }
            if matches!(form, Form::Bare | Form::Own) && !u.alias.is_empty() {
                class_of.insert((f.file, u.site_byte), u.alias.clone());
            }
            synth.push(record(
                &lang,
                form,
                &u.module,
                &u.alias,
                u.site_line,
                u.site_byte,
            ));
        }
        saved.push(std::mem::replace(&mut f.references, synth));
        settled.push((
            std::mem::take(&mut f.ns_calls),
            std::mem::take(&mut f.ns_hidden),
            std::mem::take(&mut f.dep_receivers),
            std::mem::take(&mut f.js_through),
        ));
    }
    // A name a local or parameter binds, a field, a name no callable
    // carries: data, never a callable (the value-reference reading).
    crate::value_refs::prune(facts);
    // A parameter or local in scope is the value handed over even where
    // the file imports the name (a pytest fixture taken as a parameter).
    for f in facts.iter_mut() {
        if f.references.is_empty() {
            continue;
        }
        let locals = crate::scope::FileLocals::build(f);
        let file = f.file;
        let keep: Vec<bool> = f
            .references
            .iter()
            .map(|r| {
                !matches!(
                    forms.get(&(file, r.site_byte)),
                    Some(Form::Bare | Form::New)
                ) || !crate::value_refs::value_shadowed(f, &locals, r)
            })
            .collect();
        let mut keep = keep.into_iter();
        f.references.retain(|_| keep.next().unwrap_or(false));
    }

    // The run's callables per file, by span and by simple name.
    let mut by_file: HashMap<FileId, Vec<&cgg_core::graph::CallableNode>> =
        HashMap::new();
    for c in graph.callables.values().filter(|c| !c.synthetic) {
        by_file.entry(c.file).or_default().push(c);
    }
    let scopes: HashMap<FileId, FileScope> =
        facts.iter().map(|f| (f.file, FileScope::of(f))).collect();
    let no_scope = FileScope::default();
    // Whether the callable `id` is one the record at `site` can name.
    let fits_at = |site: &(FileId, u32), name: &str, id: &CallableId| {
        forms.get(site).is_some_and(|&form| {
            graph.callables.get(id).is_some_and(|t| {
                fits(form, name, t)
                    && (form != Form::Own
                        || is_own_member(t, scopes.get(&t.file).unwrap_or(&no_scope)))
            })
        })
    };

    // Same-file readings, and which records go to the resolver.
    let mut cross: HashSet<(FileId, u32)> = HashSet::new();
    for f in facts.iter() {
        let own = by_file.get(&f.file).map(Vec::as_slice).unwrap_or(&[]);
        let scope_of = scopes.get(&f.file).unwrap_or(&no_scope);
        let locals = f
            .references
            .iter()
            .any(|r| forms.get(&(f.file, r.site_byte)) == Some(&Form::Path))
            .then(|| crate::scope::FileLocals::build(f));
        for r in &f.references {
            let Some(&form) = forms.get(&(f.file, r.site_byte)) else {
                continue;
            };
            let named: Vec<&&cgg_core::graph::CallableNode> =
                own.iter().filter(|c| fits(form, &r.name, c)).collect();
            match form {
                Form::Own
                    if class_of
                        .get(&(f.file, r.site_byte))
                        .is_some_and(|c| c.starts_with(AT_METHOD)) =>
                {
                    // A class with no name: the method is given by where
                    // it starts.
                    let at = class_of[&(f.file, r.site_byte)][AT_METHOD.len_utf8()..]
                        .parse::<u32>();
                    if let Some(one) =
                        named.iter().find(|c| at.as_ref() == Ok(&c.start_byte))
                    {
                        out.by_site.insert((f.file, r.site_byte), one.id);
                    }
                }
                Form::Own => {
                    // The classes whose bodies hold the site: those of the
                    // members enclosing it, or, outside every callable (a
                    // field initializer), the class its members surround
                    // it with.
                    let enclosing: Vec<_> = own
                        .iter()
                        .filter(|c| {
                            c.start_byte <= r.site_byte && r.site_byte < c.end_byte
                        })
                        .collect();
                    let classes: HashSet<&str> = enclosing
                        .iter()
                        .filter(|e| is_member(e, scope_of))
                        .filter_map(|e| container(e))
                        .collect();
                    let class = enclosing
                        .is_empty()
                        .then(|| class_of.get(&(f.file, r.site_byte)))
                        .flatten();
                    let hits: Vec<_> = named
                        .iter()
                        .filter(|c| {
                            is_member(c, scope_of)
                                && container(c).is_some_and(|k| {
                                    classes.contains(k)
                                        || class.is_some_and(|n| last_segment(k) == n)
                                })
                        })
                        .collect();
                    match hits.as_slice() {
                        [one] => {
                            out.by_site.insert((f.file, r.site_byte), one.id);
                        }
                        // Inherited, perhaps: the resolver's base chain.
                        [] => {
                            cross.insert((f.file, r.site_byte));
                        }
                        _ => {}
                    }
                }
                Form::Bare | Form::New => {
                    // The file's one callable of that name the site can
                    // see (a constructor wherever its class is); several
                    // are not guessed at, and none leaves the name to an
                    // import.
                    let seen: Vec<_> = named
                        .iter()
                        .filter(|c| {
                            form == Form::New
                                || visible_bare(
                                    c,
                                    r.site_byte,
                                    class_of
                                        .get(&(f.file, r.site_byte))
                                        .map(String::as_str),
                                    own,
                                    scope_of,
                                )
                        })
                        .collect();
                    match seen.as_slice() {
                        [one] => {
                            out.by_site.insert((f.file, r.site_byte), one.id);
                        }
                        [] => {
                            cross.insert((f.file, r.site_byte));
                        }
                        _ => {}
                    }
                }
                Form::Path => {
                    // Through a type this file declares (`T::m` in a
                    // static field of `T`, where no callable holds the
                    // site for the resolver to read from): that type's
                    // one member of the name. A qualifier an import or a
                    // local binds is not the file's type.
                    let q = dotted(&r.receiver_hint);
                    let head = q.split('.').next().unwrap_or("");
                    let bound_head = import_binds(f, head, r.site_byte)
                        || locals.as_ref().is_some_and(|l| l.binds(head, r.site_byte));
                    // A Go qualifier is a package, never the file's own.
                    let hits: Vec<_> = if bound_head || q.is_empty() || f.language == "go"
                    {
                        Vec::new()
                    } else {
                        named
                            .iter()
                            .filter(|c| {
                                container(c).is_some_and(|k| {
                                    let k = dotted(k);
                                    k == q || k.ends_with(&format!(".{q}"))
                                })
                            })
                            .collect()
                    };
                    match hits.as_slice() {
                        [one] => {
                            out.by_site.insert((f.file, r.site_byte), one.id);
                        }
                        [] => {
                            cross.insert((f.file, r.site_byte));
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    if !cross.is_empty() {
        // A hand-off written as a call of its own (PHP `X::m(...)`) was
        // resolved already, as that call: its edge is the reading.
        let mut at_site: HashMap<(FileId, u32), Vec<&cgg_core::graph::CallEdge>> =
            HashMap::new();
        for e in &graph.edges {
            if let Some(src) = graph.callables.get(&e.src)
                && cross.contains(&(src.file, e.site_byte))
            {
                at_site.entry((src.file, e.site_byte)).or_default().push(e);
            }
        }
        let names: HashMap<(FileId, u32), &str> = facts
            .iter()
            .flat_map(|f| {
                f.references
                    .iter()
                    .map(move |r| ((f.file, r.site_byte), r.name.as_str()))
            })
            .collect();
        for (site, edges) in at_site {
            let Some(name) = names.get(&site) else {
                continue;
            };
            let hits: Vec<_> = edges
                .iter()
                .filter(|e| fits_at(&site, name, &e.dst))
                .collect();
            if let [e] = hits.as_slice()
                && e.confidence == Confidence::High
            {
                out.by_site.insert(site, e.dst);
            }
            if !hits.is_empty() {
                cross.remove(&site);
            }
        }
    }

    if !cross.is_empty() {
        // Through a module binding: the module-scoped lookup, wherever
        // the site is.
        let vocab = crate::heads::WorkspaceVocab::build(graph, facts);
        // Sites the module-scoped lookup answered, bound or not.
        let mut decided: HashSet<(FileId, u32)> = HashSet::new();
        if facts
            .iter()
            .any(|f| MODULE_LANGS.contains(&f.language.as_str()))
        {
            let ix = crate::modules::ModuleIndex::build(graph, facts, &vocab);
            for f in facts
                .iter()
                .filter(|f| MODULE_LANGS.contains(&f.language.as_str()))
            {
                if !f
                    .references
                    .iter()
                    .any(|r| cross.contains(&(f.file, r.site_byte)))
                {
                    continue;
                }
                let mods = crate::modules::FileModules::build(&ix, f, &vocab);
                let locals = crate::scope::FileLocals::build(f);
                for r in f.references.iter().filter(|r| {
                    cross.contains(&(f.file, r.site_byte))
                        && forms.get(&(f.file, r.site_byte)) != Some(&Form::Own)
                }) {
                    if locals.shadows_receiver_head(r) {
                        decided.insert((f.file, r.site_byte));
                        continue;
                    }
                    // A name an import binds is the module lookup's alone:
                    // one it cannot place (a module imported by name, `from
                    // pkg import config`) names no callable.
                    if r.receiver_hint.is_empty() && import_binds(f, &r.name, r.site_byte)
                    {
                        decided.insert((f.file, r.site_byte));
                    }
                    let Some(scoped) =
                        mods.resolve(&ix, &f.language, f.file, r, None, &[], &|_, _| {
                            None
                        })
                    else {
                        // Not through a module binding (a Go function of
                        // the package's other files): the resolver below.
                        continue;
                    };
                    decided.insert((f.file, r.site_byte));
                    if let crate::modules::Scoped::Bound {
                        cids,
                        certain: true,
                    } = scoped
                        && let [one] = cids.as_slice()
                        && fits_at(&(f.file, r.site_byte), &r.name, one)
                    {
                        out.by_site.insert((f.file, r.site_byte), *one);
                    }
                }
            }
        }
        // A member of the object itself that its own class does not
        // declare (inherited): the intra-file link first, as for the call
        // `self.m()`, which follows a base declared in the same file.
        for f in facts.iter_mut() {
            let file = f.file;
            let own_sites: Vec<RefRecord> = f
                .references
                .iter()
                .filter(|r| {
                    forms.get(&(file, r.site_byte)) == Some(&Form::Own)
                        && cross.contains(&(file, r.site_byte))
                        && !decided.contains(&(file, r.site_byte))
                })
                .cloned()
                .collect();
            if own_sites.is_empty() {
                continue;
            }
            let all = std::mem::replace(&mut f.references, own_sites);
            let link = crate::intra_file::link_file_with_cap(f, def_ids, fanout_cap);
            f.references = all;
            let mut at: HashMap<u32, (HashSet<CallableId>, bool)> = HashMap::new();
            for e in &link.edges {
                let slot = at
                    .entry(e.site_byte)
                    .or_insert_with(|| (HashSet::new(), true));
                slot.0.insert(e.dst);
                slot.1 &= e.confidence == Confidence::High;
            }
            for (byte, (dsts, certain)) in at {
                decided.insert((file, byte));
                if let (true, [dst]) =
                    (certain, dsts.iter().collect::<Vec<_>>().as_slice())
                    && let Some(r) = f.references.iter().find(|r| r.site_byte == byte)
                    && fits_at(&(file, byte), &r.name, dst)
                {
                    out.by_site.insert((file, byte), **dst);
                }
            }
        }
        // Every other site — other languages, a member of the object
        // itself inherited from another file, a name no module binding
        // covers: the cross-file resolver over these records alone,
        // keeping a site it binds to exactly one callable with certainty.
        let mut any = false;
        for f in facts.iter_mut() {
            let file = f.file;
            f.references.retain(|r| {
                cross.contains(&(file, r.site_byte))
                    && !decided.contains(&(file, r.site_byte))
            });
            any |= !f.references.is_empty();
        }
        if any {
            let cf = crate::cross_file::resolve(
                graph, facts, fanout_cap, false, false, components,
            );
            let mut at: HashMap<(FileId, u32), (HashSet<CallableId>, bool)> =
                HashMap::new();
            for e in &cf.edges {
                let Some(src) = graph.callables.get(&e.src) else {
                    continue;
                };
                if !cross.contains(&(src.file, e.site_byte)) {
                    continue;
                }
                let slot = at
                    .entry((src.file, e.site_byte))
                    .or_insert_with(|| (HashSet::new(), true));
                slot.0.insert(e.dst);
                slot.1 &= e.confidence == Confidence::High;
            }
            let names: HashMap<(FileId, u32), &str> = facts
                .iter()
                .flat_map(|f| {
                    f.references
                        .iter()
                        .map(move |r| ((f.file, r.site_byte), r.name.as_str()))
                })
                .collect();
            for (site, (dsts, certain)) in at {
                if !certain || dsts.len() != 1 {
                    continue;
                }
                let Some(&dst) = dsts.iter().next() else {
                    continue;
                };
                let Some(name) = names.get(&site) else {
                    continue;
                };
                if !fits_at(&site, name, &dst) {
                    continue;
                }
                // A bare name the resolver read as one of the file's own
                // callables still has to be one the site can see.
                if forms.get(&site) == Some(&Form::Bare)
                    && let Some(t) = graph.callables.get(&dst)
                    && t.file == site.0
                {
                    let own = by_file.get(&site.0).map(Vec::as_slice).unwrap_or(&[]);
                    let scope_of = scopes.get(&site.0).unwrap_or(&no_scope);
                    let class = class_of.get(&site).map(String::as_str);
                    if !visible_bare(t, site.1, class, own, scope_of) {
                        continue;
                    }
                }
                out.by_site.insert(site, dst);
            }
        }
    }

    for ((f, refs), of) in facts.iter_mut().zip(saved).zip(settled) {
        f.references = refs;
        (f.ns_calls, f.ns_hidden, f.dep_receivers, f.js_through) = of;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn callable(lang: &str, qn: &str, kind: CallableKind, sig: &str) -> CallableNode {
        CallableNode {
            qualified_name: qn.to_string(),
            simple_name: last_segment(qn).to_string(),
            kind,
            language: lang.to_string(),
            signature_hint: sig.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn accessors_are_read_never_handed_over() {
        let getter = callable(
            "dart",
            "Rec::last",
            CallableKind::Method,
            "static bool get last => true;",
        );
        let method = callable(
            "dart",
            "Rec::flag",
            CallableKind::Method,
            "static bool flag() => true;",
        );
        let js = callable(
            "javascript",
            "Page.title",
            CallableKind::Method,
            "get title()",
        );
        let named_get =
            callable("javascript", "Store.get", CallableKind::Method, "get(key)");
        assert!(!fits(Form::Path, "last", &getter));
        assert!(fits(Form::Path, "flag", &method));
        assert!(!fits(Form::Own, "title", &js));
        assert!(fits(Form::Own, "get", &named_get));
    }

    #[test]
    fn a_scala_method_without_a_parameter_list_is_called() {
        let total = callable(
            "scala",
            "A::total",
            CallableKind::Function,
            "def total: Int = 1",
        );
        let typed = callable(
            "scala",
            "A::first",
            CallableKind::Function,
            "def first[T]: T",
        );
        let run = callable(
            "scala",
            "A::run",
            CallableKind::Function,
            "def run(): Unit = ()",
        );
        let with_args = callable(
            "scala",
            "A::map",
            CallableKind::Function,
            "def map[T](f: T => T)",
        );
        assert!(!fits(Form::Own, "total", &total));
        assert!(!fits(Form::Own, "first", &typed));
        assert!(fits(Form::Own, "run", &run));
        assert!(fits(Form::Own, "map", &with_args));
    }

    #[test]
    fn constructors_only_through_constructor_references() {
        let ctor = callable("java", "demo.W.W", CallableKind::Constructor, "public W()");
        let dart_ctor = callable("dart", "Box::Box", CallableKind::Method, "Box()");
        let init = callable(
            "python",
            "m.W.__init__",
            CallableKind::Method,
            "def __init__(self)",
        );
        assert!(fits(Form::New, "W", &ctor));
        assert!(!fits(Form::Bare, "W", &ctor));
        assert!(fits(Form::New, "Box", &dart_ctor));
        assert!(!fits(Form::Path, "Box", &dart_ctor));
        assert!(fits(Form::Path, "__init__", &init));
        // A misparse naming a function after a C type.
        let void = callable("c", "void", CallableKind::Function, "void");
        assert!(!fits(Form::Bare, "void", &void));
    }
}
