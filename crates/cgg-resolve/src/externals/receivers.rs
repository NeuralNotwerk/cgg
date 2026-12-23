//! Receivers followed back to what they hold.
//!
//! A call whose receiver is a local, a parameter or a field
//! (`cur.execute(…)`, `self._c.post(…)`, `app.router.add_get(…)`) names
//! no library itself. This reads the receiver as the source wrote it
//! (type propagation may have rewritten it: `FileFacts::written_receivers`)
//! and follows its head through the file's bindings
//! (`FileFacts::receiver_bindings`, recorded only under `--externals`),
//! parameters and fields to a value made by a library: a construction
//! (`constructed-receiver`), a declared type (`typed-receiver`) or a
//! call's result (`call-result-receiver`). Every step must be the one
//! binding the scope makes, so a reassigned name, a parameter or a
//! loop variable stops it, and every call on the way must have left the
//! tree (be in the file's external or stdlib bucket). Nothing here is
//! ever `high`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use cgg_core::audit::{AuditFileRecord, AuditUnresolvedCall};
use cgg_core::externals::{ExternalEvidence, ExternalKind, ReceiverBinding};
use cgg_core::ids::FileId;
use cgg_core::stdlib::{
    LIBRARY_LOAD_APIS, RECEIVER_DATA_FUNCTIONS, RECEIVER_ELEMENT_ACCESSORS,
    RECEIVER_FACTORY_FUNCTIONS, RECEIVER_PAYLOAD_MEMBERS, RECEIVER_PLAIN_DATA_METHODS,
    RECEIVER_TYPE_PRESERVING_OPERATORS, TypePreservingOperator, is_js_promise_library,
    is_js_promise_method, is_receiver_context_manager, is_receiver_library_object_method,
    is_receiver_object_method, is_receiver_passthrough_method, is_receiver_typed_method,
    is_receiver_universal_method, returns_js_library_promise,
};
use cgg_core::{FileFacts, LocalBinding, RefRecord};

use super::imported::CrossFile;
use super::{Class, FileCtx, library_of};

/// Whether the pass follows receivers in `lang`: the languages whose
/// bindings `cgg_lang::receiver_bindings` records.
pub(super) fn follows(lang: &str) -> bool {
    cgg_lang::receiver_bindings::BINDING_LANGS.contains(&lang)
}

/// How deep a receiver is followed through bindings.
const MAX_DEPTH: u32 = 8;

/// Languages where a bare name inside a method may be a field of its
/// class (an implicit `this`).
const IMPLICIT_THIS: &[&str] = &[
    "java", "groovy", "csharp", "kotlin", "scala", "swift", "dart",
];

/// Languages whose plugins record a locals table (`FileFacts::locals`):
/// another binding form of a name shows there.
const LOCALS_TABLE: &[&str] = &[
    "python",
    "javascript",
    "typescript",
    "go",
    "csharp",
    "kotlin",
    "scala",
    "swift",
    "dart",
    "rust",
    "groovy",
    "lua",
];

/// Languages where calling a capitalized name constructs it
/// (`httpx.AsyncClient()`, `OkHttpClient()`, `Dio()`).
const CALL_CONSTRUCTS: &[&str] = &["python", "kotlin", "scala", "swift", "dart"];

/// Languages that construct with `new X(…)`.
const NEW_CONSTRUCTS: &[&str] = &[
    "javascript",
    "typescript",
    "java",
    "groovy",
    "csharp",
    "php",
    "dart",
    "scala",
];

/// One link of a receiver chain after its head.
#[derive(Clone, Debug, PartialEq)]
enum Link {
    Member(String),
    Call,
    Index,
}

/// A receiver chain: `new`? head (`.member` | `(…)` | `[…]`)*.
#[derive(Clone, Debug, PartialEq)]
struct Chain {
    new: bool,
    head: String,
    links: Vec<Link>,
}

/// Where a value comes from.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Origin {
    pub kind: ExternalKind,
    pub library: String,
    pub module: String,
    pub evidence: ExternalEvidence,
    /// The value as a symbol: the type (`AsyncClient`), or the call chain
    /// it came from (`connect(…).cursor(…)`), with the members after it.
    pub path: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Value {
    Lib(Origin),
    /// An object of an in-tree type, by its simple name and the file
    /// declaring it (`None`: whatever the name means in the file read):
    /// its fields, its methods' declared results and the methods it
    /// inherits from a library are followed.
    Tree(String, Option<FileId>),
    /// What an `async` function of the tree returns: the value inside,
    /// once awaited.
    Awaitable(Box<Value>),
}

/// The per-file view the follower reads.
pub(super) struct Receivers<'a> {
    lang: &'a str,
    facts: &'a FileFacts,
    by_target: HashMap<&'a str, Vec<&'a ReceiverBinding>>,
    /// `(site_byte, name)` → the receiver as written, for receivers type
    /// propagation rewrote (the first rewrite wins).
    written: HashMap<(u32, &'a str), &'a str>,
    /// Definitions as `(start, end, index)`, by start (outer first), and
    /// each one's enclosing definition (a position in `defs`).
    defs: Vec<(u32, u32, usize)>,
    parent: Vec<Option<usize>>,
    /// The file's locals, by name.
    locals: HashMap<&'a str, Vec<&'a LocalBinding>>,
    /// Parameter names per definition, read once.
    params: RefCell<HashMap<usize, HashSet<String>>>,
    /// Call names that left the tree, with their `(line, byte)`.
    bucket: HashMap<&'a str, Vec<(u32, u32)>>,
    /// The bases of each class the file declares, by qualified name.
    class_bases: HashMap<&'a str, Vec<&'a [String]>>,
    /// JS/TS: from each byte on, whether `this` is another object than the
    /// enclosing class's (`function () { this.x }`), sorted.
    this_rebound: Vec<(u32, bool)>,
    /// Java: the file has an `import static T.*`.
    static_wildcard: bool,
    /// Values other in-tree files bind (`imported-receiver`), when the
    /// pass reads them for this file.
    cross: Option<&'a dyn CrossFile>,
}

impl<'a> Receivers<'a> {
    pub(super) fn build(facts: &'a FileFacts, rec: &'a AuditFileRecord) -> Self {
        let mut by_target: HashMap<&str, Vec<&ReceiverBinding>> = HashMap::new();
        for b in &facts.receiver_bindings {
            by_target.entry(b.target.as_str()).or_default().push(b);
        }
        let mut written: HashMap<(u32, &str), &str> = HashMap::new();
        for (byte, name, as_written) in &facts.written_receivers {
            written
                .entry((*byte, name.as_str()))
                .or_insert(as_written.as_str());
        }
        let mut defs: Vec<(u32, u32, usize)> = facts
            .definitions
            .iter()
            .enumerate()
            .filter(|(_, d)| d.end_byte > d.start_byte)
            .map(|(i, d)| (d.start_byte, d.end_byte, i))
            .collect();
        defs.sort_by_key(|&(s, e, i)| (s, std::cmp::Reverse(e), i));
        let mut parent = Vec::with_capacity(defs.len());
        let mut stack: Vec<usize> = Vec::new();
        for (k, &(s, e, _)) in defs.iter().enumerate() {
            while stack.last().is_some_and(|&t| defs[t].1 <= s) {
                stack.pop();
            }
            parent.push(stack.last().copied().filter(|&t| defs[t].1 >= e));
            stack.push(k);
        }
        let mut locals: HashMap<&str, Vec<&LocalBinding>> = HashMap::new();
        for l in &facts.locals {
            locals.entry(l.name.as_str()).or_default().push(l);
        }
        let mut bucket: HashMap<&str, Vec<(u32, u32)>> = HashMap::new();
        for c in rec.stdlib_calls.iter().chain(rec.external_calls.iter()) {
            let tail = c.name.rsplit(['.', ':', '/']).next().unwrap_or(&c.name);
            bucket
                .entry(tail)
                .or_default()
                .push((c.site_line, c.site_byte));
        }
        Receivers {
            lang: facts.language.as_str(),
            facts,
            by_target,
            written,
            defs,
            parent,
            locals,
            params: RefCell::new(HashMap::new()),
            class_bases: {
                let mut out: HashMap<&str, Vec<&[String]>> = HashMap::new();
                for c in &facts.classes {
                    out.entry(c.class_qn.as_str())
                        .or_default()
                        .push(&c.base_types);
                }
                out
            },
            this_rebound: this_scopes(facts),
            static_wildcard: facts
                .imports
                .iter()
                .any(|i| i.kind == "from-import" && i.alias == "*"),
            bucket,
            cross: None,
        }
    }

    /// Follow names another in-tree file binds through `cross`.
    pub(super) fn with_cross(mut self, cross: &'a dyn CrossFile) -> Self {
        self.cross = Some(cross);
        self
    }

    /// The receiver as the source wrote it, when type propagation or the
    /// resolver replaced it with a type: the one recorded at the rewrite,
    /// else the call's own record when the audit carries another.
    pub(super) fn as_written<'r>(
        &'r self,
        c: &AuditUnresolvedCall,
        r: Option<&'r RefRecord>,
    ) -> Option<&'r str> {
        self.written
            .get(&(c.site_byte, c.name.as_str()))
            .copied()
            .or_else(|| {
                r.map(|r| r.receiver_hint.as_str())
                    .filter(|h| !c.receiver_hint.is_empty() && *h != c.receiver_hint)
            })
    }

    /// The origin of the receiver of a call no other rung attributed;
    /// `cross`: also through a value another in-tree file binds.
    pub(super) fn site_origin(
        &self,
        ctx: &FileCtx,
        c: &AuditUnresolvedCall,
        r: Option<&RefRecord>,
        hint: &str,
        cross: bool,
    ) -> Option<Origin> {
        // A value reference names a function; it calls nothing through
        // its receiver.
        if r.is_some_and(|r| r.value_ref || r.property_read) {
            return None;
        }
        // A method every value has belongs to no one library, except a
        // promise library's own `then` (judged on the value, below).
        let tail = c.name.rsplit(['.', ':']).next().unwrap_or(&c.name);
        let promise_method = js(self.lang) && is_js_promise_method(tail);
        if is_receiver_universal_method(self.lang, tail) && !promise_method {
            return None;
        }
        let written = self.as_written(c, r).unwrap_or(hint);
        let Some(chain) = parse_chain(self.lang, written) else {
            if is_receiver_object_method(self.lang, tail) {
                return None;
            }
            return self.operator_receiver(ctx, c, written, cross);
        };
        // `equals`/`toString` on what a member or a call handed back (a
        // getter's `String`), not on a declared value or its own field:
        // the library's only when each of those members is known to
        // return the library's own objects (`path.getParent()`).
        let own = usize::from(matches!(chain.head.as_str(), "this" | "self"));
        let handed_back = is_receiver_object_method(self.lang, tail)
            .then(|| chain.links.get(own..).unwrap_or(&[]));
        if handed_back.is_some_and(|l| l.first() == Some(&Link::Call)) {
            return None;
        }
        if chain.new {
            return None;
        }
        let mut f = Follow {
            rv: self,
            ctx,
            visited: HashSet::new(),
            cross: if cross { self.cross } else { None },
        };
        let window = (c.site_line, c.site_byte);
        // `super.m()`, Python's `super().m()`: the enclosing class's bases.
        let bases_only = chain.head == "super"
            && match self.lang {
                "python" => chain.links == [Link::Call],
                _ => chain.links.is_empty(),
            };
        let v = if bases_only {
            Value::Tree(self.owner_at(c.site_byte)?, None)
        } else {
            f.chain_value(&chain, c.site_byte, Span::Near(window), 0)?
        };
        match v {
            Value::Lib(o) if !o.path.is_empty() => {
                if promise_method && !holds_library_promise(&o) {
                    return None;
                }
                if handed_back.is_some_and(|links| {
                    links.iter().any(|l| match l {
                        Link::Member(m) => {
                            !(is_receiver_library_object_method(
                                self.lang, &o.library, &o.module, m,
                            ) || cgg_core::stdlib::is_receiver_library_member(
                                self.lang, &o.library, m,
                            ))
                        }
                        Link::Call => false,
                        Link::Index => true,
                    })
                }) {
                    return None;
                }
                Some(o)
            }
            Value::Tree(class, file) if !promise_method => {
                let on_self =
                    bases_only || (chain.head == "this" && chain.links.is_empty());
                if on_self && !self.in_own_class(c.site_byte, &class) {
                    return None;
                }
                f.cross?
                    .inherited(self.facts, &class, file, tail, bases_only)
            }
            _ => None,
        }
    }

    /// Java: the origin of a bare call no import binds (`refresh()`), a
    /// method the class around it inherits from a library.
    pub(super) fn bare_origin(&self, c: &AuditUnresolvedCall) -> Option<Origin> {
        let name = c.name.as_str();
        if self.lang != "java"
            || !name.starts_with(char::is_lowercase)
            || matches!(name, "super" | "this")
            || !name.chars().all(|ch| ch.is_alphanumeric() || ch == '_')
            // Any static import may be what supplies the name.
            || self.static_wildcard
        {
            return None;
        }
        let owner = self.owner_at(c.site_byte)?;
        if !self.in_own_class(c.site_byte, &owner) {
            return None;
        }
        self.cross?.inherited_bare(self.facts, &owner, name)
    }

    /// The in-tree method a hand-off of a value's member names, where
    /// [`crate::handoffs`], which runs before anything is typed, bound
    /// none: through a variable or field of an in-tree class
    /// (`svc::handle`, `self.svc.handle`), a name Python's `from m import
    /// *` binds, Java's `Outer.this::m`, and a
    /// Java constructor reference to a class of the package (`Task::new`).
    pub(super) fn handoff_target(
        &self,
        ctx: &FileCtx,
        u: &cgg_core::externals::ExternalUse,
    ) -> Option<(FileId, u32)> {
        let cross = self.cross.filter(|c| c.reads(self.lang))?;
        if u.form == "callback-constructor" {
            let (file, class) = cross.class(self.facts, &u.module)?;
            return cross.method_at(self.facts, &class, Some(file), &u.module);
        }
        if u.form == "callback-argument" && self.lang == "python" {
            let name = u.module.as_str();
            let bound = self.by_target.contains_key(name)
                || self.locals_of(name).iter().any(|l| {
                    !l.param || (l.start_byte <= u.site_byte && u.site_byte < l.end_byte)
                })
                || self
                    .levels(u.site_byte)
                    .iter()
                    .any(|&d| self.has_param(d, name));
            return if bound {
                None
            } else {
                cross.star_function(self.facts, name)
            };
        }
        if u.form != "callback-path" {
            return None;
        }
        if self.lang == "java"
            && let Some(outer) = u.alias.strip_suffix(".this")
        {
            let class = outer.rsplit('.').next().unwrap_or(outer);
            return cross.method_at(self.facts, class, None, &u.module);
        }
        let chain = parse_chain(self.lang, &u.alias)?;
        let mut f = Follow {
            rv: self,
            ctx,
            visited: HashSet::new(),
            cross: self.cross,
        };
        let window = Span::Near((u.site_line, u.site_byte));
        match f.chain_value(&chain, u.site_byte, window, 0)? {
            Value::Tree(class, file) => {
                cross.method_at(self.facts, &class, file, &u.module)
            }
            Value::Lib(_) | Value::Awaitable(_) => None,
        }
    }

    /// Whether `this` at `byte` is an object of the class `owner` named by
    /// the enclosing method, not of an anonymous class written in it: a
    /// Java method record carries the bases of the class it is really in.
    fn in_own_class(&self, byte: u32, owner: &str) -> bool {
        if self.lang != "java" {
            return true;
        }
        let Some(d) = self.innermost_def(byte) else {
            return false;
        };
        let d = &self.facts.definitions[d];
        let Some(class) = d
            .qualified_name
            .strip_suffix(d.simple_name.as_str())
            .map(|q| q.trim_end_matches('.'))
        else {
            return false;
        };
        class.rsplit('.').next() == Some(owner)
            && self
                .class_bases
                .get(class)
                .is_some_and(|v| v.contains(&d.base_types.as_slice()))
    }

    /// The type a site's receiver is declared with when no import binds
    /// it: a type of the program, or one a wildcard import supplies.
    pub(super) fn site_tree_type(
        &self,
        ctx: &FileCtx,
        c: &AuditUnresolvedCall,
        r: Option<&RefRecord>,
        hint: &str,
    ) -> Option<String> {
        let chain = parse_chain(self.lang, self.as_written(c, r).unwrap_or(hint))?;
        // The field itself, never a member of it.
        if chain.new || chain.links.len() != 1 {
            return None;
        }
        let mut f = Follow {
            rv: self,
            ctx,
            visited: HashSet::new(),
            cross: None,
        };
        let window = Span::Near((c.site_line, c.site_byte));
        match f.chain_value(&chain, c.site_byte, window, 0)? {
            Value::Tree(t, _) => Some(t),
            Value::Lib(_) | Value::Awaitable(_) => None,
        }
    }

    /// The library value a module-level name of this file holds, for a
    /// file importing it (`hub = fancyfw.Hub()`, read from `from core
    /// import hub`): the file's one binding of the name, outside every
    /// definition, with no other binding of it anywhere in the file (a
    /// function's `global` or a plain assignment could rebind it).
    pub(super) fn exported_value(
        &self,
        ctx: &FileCtx,
        name: &str,
        cross: Option<&dyn CrossFile>,
    ) -> Option<Origin> {
        let records = self.by_target.get(name).map(Vec::as_slice).unwrap_or(&[]);
        if records.len() > 1
            || records.iter().any(|b| self.innermost_def(b.byte).is_some())
        {
            return None;
        }
        let mut f = Follow {
            rv: self,
            ctx,
            visited: HashSet::new(),
            cross,
        };
        let chain = Chain {
            new: false,
            head: name.to_string(),
            links: Vec::new(),
        };
        match f.chain_value(&chain, u32::MAX, Span::Bytes(0, 0), 0)? {
            Value::Lib(o) if !o.path.is_empty() => Some(o),
            _ => None,
        }
    }

    /// The library value a member of one of this file's types holds,
    /// read through the type's name from another file (`Core.CLIENT`).
    pub(super) fn member_value(
        &self,
        ctx: &FileCtx,
        owner: &str,
        field: &str,
        cross: Option<&dyn CrossFile>,
    ) -> Option<Origin> {
        let mut f = Follow {
            rv: self,
            ctx,
            visited: HashSet::new(),
            cross,
        };
        match f.own_field_value(owner, field, 0)? {
            Value::Lib(o) if !o.path.is_empty() => Some(o),
            _ => None,
        }
    }

    /// The value a member of one of this file's types holds: a field, as
    /// [`Self::member_value`] reads it, in-tree types included.
    pub(super) fn field(
        &self,
        ctx: &FileCtx,
        owner: &str,
        field: &str,
        cross: &dyn CrossFile,
    ) -> Option<Value> {
        let mut f = Follow {
            rv: self,
            ctx,
            visited: HashSet::new(),
            cross: Some(cross),
        };
        f.own_field_value(owner, field, 0)
    }

    /// The value a declared type of this file names.
    pub(super) fn declared_value(&self, ctx: &FileCtx, ty: &str) -> Option<Value> {
        let mut f = Follow {
            rv: self,
            ctx,
            visited: HashSet::new(),
            cross: None,
        };
        f.type_value(ty)
    }

    fn innermost_def(&self, byte: u32) -> Option<usize> {
        self.levels(byte).first().copied()
    }

    /// The definitions containing `byte`, innermost first: from the last
    /// one starting at or before it, up its enclosing definitions.
    fn levels(&self, byte: u32) -> Vec<usize> {
        let mut out = Vec::new();
        let last = self.defs.partition_point(|&(s, _, _)| s <= byte);
        let mut k = last.checked_sub(1);
        while let Some(i) = k {
            let (s, e, d) = self.defs[i];
            if s <= byte && byte < e {
                out.push(d);
            }
            k = self.parent[i];
        }
        out
    }

    /// The locals of `name`.
    fn locals_of(&self, name: &str) -> &[&'a LocalBinding] {
        self.locals.get(name).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Whether a definition has a parameter `name`.
    fn has_param(&self, def: usize, name: &str) -> bool {
        self.params
            .borrow_mut()
            .entry(def)
            .or_insert_with(|| self.param_names(def))
            .contains(name)
    }

    /// Whether `this` at `byte` is not an object of the enclosing class.
    fn this_is_rebound(&self, byte: u32) -> bool {
        let i = self.this_rebound.partition_point(|&(from, _)| from <= byte);
        i > 0 && self.this_rebound[i - 1].1
    }

    /// The simple name of the type whose method holds `byte`.
    fn owner_at(&self, byte: u32) -> Option<String> {
        for i in self.levels(byte) {
            let qn = &self.facts.definitions[i].qualified_name;
            let segs: Vec<&str> = qn
                .split(['.', ':', '\\', '#', '/'])
                .filter(|s| !s.is_empty())
                .collect();
            if segs.len() >= 2 {
                return Some(segs[segs.len() - 2].to_string());
            }
        }
        None
    }

    /// Whether a call named `name` left the tree within `span`.
    fn left_tree(&self, name: &str, span: Span) -> bool {
        let Some(sites) = self.bucket.get(name) else {
            return false;
        };
        sites.iter().any(|&(line, byte)| match span {
            Span::Bytes(s, e) => s <= byte && byte < e,
            Span::Near((l, _)) => line + 10 >= l && line <= l + 10,
        })
    }

    /// The parameter names of a definition (every identifier in its
    /// parameter lists: a type name among them only makes this stricter).
    fn param_names(&self, def: usize) -> HashSet<String> {
        let d = &self.facts.definitions[def];
        let sig = d.signature_hint.as_str();
        let mut out = HashSet::new();
        let mut lists: Vec<&str> = Vec::new();
        if self.lang == "go" {
            // `func (s *S) m(…)`: the receiver list and the parameters.
            let body = sig.split('{').next().unwrap_or(sig);
            let mut rest = body;
            for _ in 0..2 {
                let Some(open) = rest.find('(') else { break };
                let Some(close) = matching(rest, open) else {
                    break;
                };
                lists.push(&rest[open + 1..close]);
                rest = &rest[close + 1..];
            }
        } else if self.lang == "ruby" {
            // A Ruby hint runs into the body; only a parenthesized list
            // right after the name is the parameters.
            if let Some(after) = sig.trim_start().strip_prefix("def").map(str::trim_start)
                && let Some(open) = after.find(|ch: char| ch == '(' || ch.is_whitespace())
                && after[open..].starts_with('(')
                && let Some(close) = matching(after, open)
            {
                lists.push(&after[open + 1..close]);
            }
        } else if let Some(p) = crate::type_hints::param_list(sig) {
            lists.push(p);
        }
        // Where a parameter's name comes first (`base: Path = …`), only the
        // name binds: the annotation's and default's names do not.
        let name_first = NAME_FIRST_PARAMS.contains(&self.lang);
        let names: Vec<&str> = lists
            .iter()
            .flat_map(|l| {
                if name_first {
                    cgg_core::stdlib::split_top_level_commas(l)
                        .into_iter()
                        .map(param_name_part)
                        .collect()
                } else {
                    vec![*l]
                }
            })
            .collect();
        for l in names {
            for w in l.split(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '$'))
            {
                // PHP writes the sigil on the name, never on its type.
                if self.lang == "php" && !w.starts_with('$') {
                    continue;
                }
                let w = w.trim_start_matches('$');
                if !w.is_empty() {
                    out.insert(w.to_string());
                }
            }
        }
        out
    }

    /// The declared type of parameter `name` of a definition, if any.
    fn param_type(&self, def: usize, name: &str) -> Option<String> {
        let d = &self.facts.definitions[def];
        let typed = if self.lang == "go" {
            crate::type_hints::go_param_types(d)
        } else {
            crate::type_hints::collect_param_types(d, self.lang)
        };
        typed
            .into_iter()
            .find(|(_, n, _)| n.trim_start_matches('$') == name)
            .map(|(_, _, t)| t)
    }
}

/// Where a call link must be found in the bucket.
#[derive(Clone, Copy)]
enum Span {
    /// Within a binding statement.
    Bytes(u32, u32),
    /// Near a call site (`(line, byte)`): a receiver written in the call
    /// itself, whose own calls sit on the call's lines.
    Near((u32, u32)),
}

/// JavaScript or TypeScript.
fn js(lang: &str) -> bool {
    matches!(lang, "javascript" | "typescript")
}

/// Whether a followed value is a promise of a library that defines its
/// own (`Promise.map(…)` of bluebird, `d.promise` of a `Q.defer()`): a
/// promise made or declared as one, or the result of a call that returns
/// one.
fn holds_library_promise(o: &Origin) -> bool {
    if !is_js_promise_library(&o.library) {
        return false;
    }
    match o.path.last() {
        Some(p) if p.ends_with("(…)") => {
            returns_js_library_promise(&o.library, last_segment(p))
        }
        Some(p) => p == "promise" || o.path.len() == 1,
        None => false,
    }
}

struct Follow<'p, 'a> {
    rv: &'p Receivers<'a>,
    ctx: &'p FileCtx<'p>,
    visited: HashSet<(String, u32)>,
    cross: Option<&'p dyn CrossFile>,
}

impl Follow<'_, '_> {
    fn lang(&self) -> &str {
        self.rv.lang
    }

    /// The value a chain evaluates to, its head read at `at`.
    fn chain_value(
        &mut self,
        chain: &Chain,
        at: u32,
        span: Span,
        depth: u32,
    ) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        if chain.head == "this" && self.rv.this_is_rebound(at) {
            return None;
        }
        let (value, rest): (Value, &[Link]) = if chain.head == "this" {
            let owner = self.rv.owner_at(at)?;
            (Value::Tree(owner, None), &chain.links[..])
        } else if let Some(v) = self.import_root(chain, at, span) {
            v
        } else if let Some(v) = self.tree_root(chain, at) {
            (v, &chain.links[1..])
        } else if chain.new {
            return None;
        } else if let Some(v) = self.name_value(&chain.head, at, depth) {
            (v, &chain.links[..])
        } else if let Some((o, used)) = self.imported_value(chain, at) {
            (Value::Lib(o), &chain.links[used..])
        } else {
            return None;
        };
        self.apply_links(value, rest, span, depth)
    }

    /// A chain opening with a call of the tree's own: an object of an
    /// in-tree class (`Repo()`, `new Repo()`), or what a function, or a
    /// Java method of the enclosing class, declares it returns.
    fn tree_root(&mut self, chain: &Chain, at: u32) -> Option<Value> {
        let cross = self.cross?;
        let lang = self.rv.lang;
        if chain.links.first() != Some(&Link::Call) || !cross.reads(lang) {
            return None;
        }
        let head = chain.head.as_str();
        if self
            .ctx
            .binds
            .get(head)
            .is_some_and(|b| b.class != Class::Internal)
        {
            return None;
        }
        if chain.new || (lang == "python" && head.starts_with(char::is_uppercase)) {
            if self.bound_locally(head, at) {
                return None;
            }
            let (file, class) = cross.class(self.rv.facts, head)?;
            return Some(Value::Tree(class, Some(file)));
        }
        if lang == "java" {
            let owner = self.rv.owner_at(at)?;
            if !self.rv.in_own_class(at, &owner) {
                return None;
            }
            return cross.member(self.rv.facts, &owner, None, head, true);
        }
        if self
            .rv
            .levels(at)
            .iter()
            .any(|&d| self.rv.has_param(d, head))
        {
            return None;
        }
        cross.function_result(self.rv.facts, head)
    }

    /// A chain headed by a name another in-tree file binds: imported
    /// (`from core import hub`, `import * as core`), or in scope without
    /// an import (a Go package's `var`, a type's static member). Never
    /// when the name is bound in scope here, or by an import that is not
    /// the tree's. The value, and how many leading links naming its
    /// members the lookup read.
    fn imported_value(&mut self, chain: &Chain, at: u32) -> Option<(Origin, usize)> {
        let cross = self.cross?;
        let bind = match self.ctx.binds.get(chain.head.as_str()) {
            Some(b) if b.class == Class::Internal => Some(b.module.as_str()),
            Some(_) => return None,
            None => None,
        };
        if self.bound_locally(&chain.head, at) {
            return None;
        }
        let members: Vec<String> = chain
            .links
            .iter()
            .map_while(|l| match l {
                Link::Member(m) => Some(m.clone()),
                _ => None,
            })
            .collect();
        let (o, used) = cross.value(self.rv.facts, &chain.head, &members, bind)?;
        (used <= members.len()).then_some((o, used))
    }

    /// `value` followed through `rest`: members of a library value and
    /// calls of them that left the tree, fields of an in-tree one.
    fn apply_links(
        &mut self,
        mut value: Value,
        rest: &[Link],
        span: Span,
        depth: u32,
    ) -> Option<Value> {
        // The links after the head (or after the import root's own
        // construction or call).
        let mut last_member: Option<String> = None;
        let mut result_read = false;
        for (i, link) in rest.iter().enumerate() {
            // The call of an in-tree method, whose result was read off
            // its declaration at the member.
            if std::mem::take(&mut result_read) {
                last_member = None;
                continue;
            }
            let called = rest.get(i + 1) == Some(&Link::Call);
            value = match (value, link) {
                // A method of the program's own type holds what it
                // declares it returns.
                (Value::Tree(owner, file), Link::Member(m)) if called => {
                    result_read = true;
                    self.cross?.member(self.rv.facts, &owner, file, m, true)?
                }
                (Value::Tree(owner, file), Link::Member(m)) => {
                    last_member = Some(m.clone());
                    self.field_value(&owner, file, m, depth + 1)?
                }
                (Value::Tree(..) | Value::Awaitable(_), _) => return None,
                (Value::Lib(mut o), Link::Member(m)) => {
                    // A member of a module (`x = np.linalg`) is the
                    // module's; one of a value has a type of its own.
                    if !called
                        && (RECEIVER_PAYLOAD_MEMBERS.contains(&m.as_str())
                            || o.evidence != ExternalEvidence::ChainHead)
                        && member_leaves_library(self.rv.lang, &o.library, m)
                    {
                        return None;
                    }
                    o.path.push(m.clone());
                    last_member = Some(m.clone());
                    Value::Lib(o)
                }
                (Value::Lib(o), Link::Call)
                    if matches!(
                        last_member.as_deref(),
                        Some("__enter__" | "__aenter__")
                    ) =>
                {
                    last_member = None;
                    Value::Lib(entered(self.rv.lang, o)?)
                }
                (Value::Lib(mut o), Link::Call) => {
                    let name = last_member.take()?;
                    // `Session.get` of a value made or declared a `Session`.
                    let own_method = match o.path.as_slice() {
                        [ty, _] => is_receiver_typed_method(
                            self.rv.lang,
                            &o.library,
                            last_segment(ty),
                            &name,
                        ),
                        _ => false,
                    };
                    let library_object = own_method
                        || is_receiver_library_object_method(
                            self.rv.lang,
                            &o.library,
                            &o.module,
                            &name,
                        )
                        || (js(self.rv.lang)
                            && returns_js_library_promise(&o.library, &name)
                            && {
                                let mut before = o.clone();
                                before.path.pop();
                                holds_library_promise(&before)
                            });
                    if (returns_data(self.rv.lang, &o.library, &name) && !library_object)
                        || !self.rv.left_tree(&name, span)
                    {
                        return None;
                    }
                    if let Some(p) = o.path.last_mut() {
                        p.push_str("(…)");
                    }
                    o.evidence = ExternalEvidence::CallResultReceiver;
                    Value::Lib(o)
                }
                (Value::Lib(_), Link::Index) => return None,
            };
        }
        Some(value)
    }

    /// A chain headed by a name a non-internal import binds, with no
    /// binding of the name in scope at `at`: the value of its root
    /// (construction or call), and the links after that root.
    fn import_root<'c>(
        &mut self,
        chain: &'c Chain,
        at: u32,
        span: Span,
    ) -> Option<(Value, &'c [Link])> {
        let b = self.ctx.binds.get(chain.head.as_str())?;
        if b.class == Class::Internal || self.bound_locally(&chain.head, at) {
            return None;
        }
        let lang = self.lang();
        let kind = match b.class {
            Class::Stdlib => ExternalKind::Stdlib,
            Class::System => ExternalKind::System,
            _ => ExternalKind::ThirdParty,
        };
        let library = library_of(lang, &b.module, b.class);
        // The members up to the first call, and that call.
        let first_call = chain.links.iter().position(|l| *l == Link::Call);
        let members: Vec<&str> = chain.links[..first_call.unwrap_or(chain.links.len())]
            .iter()
            .filter_map(|l| match l {
                Link::Member(m) => Some(m.as_str()),
                _ => None,
            })
            .collect();
        if members.len() != first_call.unwrap_or(chain.links.len()) {
            // An index before any call.
            return None;
        }
        let capital = |s: &str| s.starts_with(char::is_uppercase);
        let type_head = capital(&chain.head);
        let default_import = self.ctx.default_imports.contains(chain.head.as_str());
        let module_root = b.module_binding || default_import;
        let module = b.module.clone();
        let origin = |evidence, path: Vec<String>| Origin {
            kind,
            library: library.clone(),
            module: module.clone(),
            evidence,
            path,
        };
        let Some(call_at) = first_call else {
            // No call: a member of the module or type itself
            // (`x = np.linalg`). Read it as the chain written whole.
            if members.is_empty() || !(module_root || type_head) {
                return None;
            }
            let mut path = vec![];
            if !b.module_binding
                || (type_head && !module_alias(lang, &b.module, &chain.head))
            {
                path.push(self.exported_head(&chain.head, b.module_binding));
            }
            path.extend(members.iter().map(|m| m.to_string()));
            return Some((Value::Lib(origin(ExternalEvidence::ChainHead, path)), &[]));
        };
        let callee = members.last().copied().unwrap_or(chain.head.as_str());
        let rest = &chain.links[call_at + 1..];
        // A module's own function returning data (`json.loads(s)`), or a
        // method of something the module holds returning an element
        // (`os.environ.get(k)`, `Registry.instance().get(k)`).
        if (b.module_binding
            && !type_head
            && members.len() == 1
            && RECEIVER_DATA_FUNCTIONS.contains(&callee))
            || ((members.len() >= 2 || type_head)
                && returns_data(lang, &library, callee)
                && !(members.len() == 1
                    && (is_receiver_typed_method(lang, &library, &chain.head, callee)
                        || js(lang) && returns_js_library_promise(&library, callee))))
        {
            return None;
        }
        // A library load (`ffi.load("z")`, `ctypes.CDLL(p)`): what it
        // returns holds the loaded library's functions, not the loader's.
        let written: Vec<&str> = std::iter::once(chain.head.as_str())
            .chain(members.iter().copied())
            .collect();
        if is_library_load(lang, &written) {
            return None;
        }
        // A construction: `new X(…)`, `X.new(…)`, `X::new(…)`, or a
        // capitalized call where calling a type constructs it.
        let constructed: Option<&str> = if chain.new && NEW_CONSTRUCTS.contains(&lang) {
            Some(callee)
        } else if callee == "new"
            && matches!(lang, "ruby" | "rust")
            && !members.is_empty()
        {
            let ty = if members.len() >= 2 {
                members[members.len() - 2]
            } else {
                chain.head.as_str()
            };
            capital(ty).then_some(ty)
        } else if CALL_CONSTRUCTS.contains(&lang) && capital(callee) {
            Some(callee)
        } else {
            None
        };
        if chain.new && constructed.is_none() {
            return None;
        }
        // A lazy cell (`Lazy::new(|| Client::new())`) derefs to what its
        // closure makes, and a proxy (`LocalProxy(lambda: …)`) forwards to
        // the object it wraps: neither is the wrapping library's object.
        if constructed.is_some_and(|t| {
            (lang == "rust" && cgg_core::rust_types::LAZY_DEREF_WRAPPERS.contains(&t))
                || cgg_core::stdlib::PROXY_CONSTRUCTORS.contains(&t)
        }) {
            return None;
        }
        if constructed.is_some() {
            // The type as written below the module it came through
            // (`client.HTTPConnection` for `http.client.HTTPConnection()`),
            // without a Ruby/Rust `new`.
            let mut path: Vec<String> = Vec::new();
            if !b.module_binding
                || (type_head && !module_alias(lang, &b.module, &chain.head))
            {
                path.push(self.exported_head(&chain.head, b.module_binding));
            }
            path.extend(members.iter().map(|m| m.to_string()));
            if callee == "new" && matches!(lang, "ruby" | "rust") {
                path.pop();
            }
            return Some((
                Value::Lib(origin(ExternalEvidence::ConstructedReceiver, path)),
                rest,
            ));
        }
        // A function's result: through the module itself, a type, or a
        // default export (`express()`), never a function taken out of a
        // module (`verify(mock)` returns the program's own value).
        if !(module_root
            || type_head
            || is_library_factory(lang, &library, callee, &members))
        {
            return None;
        }
        if !self.rv.left_tree(callee, span) {
            return None;
        }
        // The module a function is written through is the library, not a
        // part of the symbol; a type (`Javalin.create`) or a default
        // export (`express()`) is.
        let mut path: Vec<String> = Vec::new();
        if !b.module_binding
            || members.is_empty()
            || (type_head && !module_alias(lang, &b.module, &chain.head))
        {
            path.push(self.exported_head(&chain.head, b.module_binding));
        }
        path.extend(members.iter().map(|m| m.to_string()));
        if let Some(p) = path.last_mut() {
            p.push_str("(…)");
        }
        Some((
            Value::Lib(origin(ExternalEvidence::CallResultReceiver, path)),
            rest,
        ))
    }

    /// The name a chain's head stands for in its library: the name the
    /// module exports it under (`DES` for `from Crypto.Cipher import DES
    /// as D`) when a from-style import takes it out of a module, else as
    /// written.
    fn exported_head(&self, head: &str, module_binding: bool) -> String {
        if module_binding {
            // `using T = A.B.Type;`, `import a.b.C as D`, `use A\B as C;`:
            // the type the alias stands for.
            let aliased = matches!(
                self.rv.lang,
                "csharp" | "kotlin" | "scala" | "groovy" | "php"
            )
            .then(|| self.ctx.binds.get(head))
            .flatten()
            .and_then(|b| b.module.rsplit(['.', '\\', ':']).next())
            .filter(|l| {
                head.starts_with(char::is_uppercase) && l.starts_with(char::is_uppercase)
            });
            return aliased.unwrap_or(head).to_string();
        }
        match self.ctx.members.get(head) {
            Some(orig) if !matches!(orig.as_str(), "default" | "*" | "") => orig.clone(),
            _ => head.to_string(),
        }
    }

    /// Whether `name` has a binding (parameter, local, assignment) in a
    /// definition holding `at`, or at file level.
    fn bound_locally(&self, name: &str, at: u32) -> bool {
        let rv = self.rv;
        if rv.levels(at).iter().any(|&d| rv.has_param(d, name)) {
            return true;
        }
        // The import's own declaration (`const m = require("m")`, Lua's
        // `local m = require("m")`) binds the name to the import.
        // A binding of the name elsewhere in the file shadows it here too
        // (conservatively), but never the binding whose own initializer is
        // being read (`let interval = interval(d)`: the import), nor one in
        // a definition that does not enclose `at`.
        // What a destructured `require` declares (`const { X } =
        // require("m")`) is the import: the first binding of the name at
        // or after the statement.
        let first_from = |from: u32| {
            let records = rv.by_target.get(name).into_iter().flatten().map(|b| b.byte);
            let locals = rv.locals_of(name).iter().map(|l| l.decl_byte);
            records.chain(locals).filter(|&d| d >= from).min()
        };
        let imports: Vec<(u32, u32)> = rv
            .facts
            .external_uses
            .iter()
            .filter(|u| {
                u.form == cgg_lang::externals::FORM_DESTRUCTURED_REQUIRE
                    && u.alias == name
            })
            .filter_map(|u| Some((u.site_byte, first_from(u.site_byte)?)))
            .collect();
        let imported_at = |byte: u32| {
            imports
                .iter()
                .any(|&(from, first)| byte == first || (from..first).contains(&byte))
        };
        let levels = rv.levels(at);
        let records: Vec<&ReceiverBinding> = rv
            .by_target
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or(&[])
            .iter()
            .copied()
            .filter(|b| !(b.byte <= at && at < b.end_byte))
            .filter(|b| !(b.value.is_empty() && imported_at(b.byte)))
            .filter(|b| rv.innermost_def(b.byte).is_none_or(|d| levels.contains(&d)))
            .collect();
        if !records.is_empty() {
            return !records.iter().all(|b| is_import_call(&b.value));
        }
        rv.locals_of(name)
            .iter()
            .any(|l| l.start_byte <= at && at < l.end_byte && !imported_at(l.decl_byte))
    }

    /// The value a plain name holds at `at`: the innermost scope that
    /// binds it decides, and it must bind it exactly once.
    fn name_value(&mut self, name: &str, at: u32, depth: u32) -> Option<Value> {
        if !self.visited.insert((name.to_string(), at)) {
            return None;
        }
        let rv = self.rv;
        let lang = rv.lang;
        // A closure or lambda parameter of the name around `at`.
        if rv
            .locals_of(name)
            .iter()
            .any(|l| l.param && l.start_byte <= at && at < l.end_byte)
        {
            let typed = rv.levels(at).into_iter().find(|&d| rv.has_param(d, name))?;
            return self.param_value(typed, name);
        }
        let levels = rv.levels(at);
        let records = rv.by_target.get(name).map(Vec::as_slice).unwrap_or(&[]);
        for (n, level) in levels.iter().map(|&d| Some(d)).chain([None]).enumerate() {
            if let Some(d) = level
                && rv.has_param(d, name)
            {
                return self.param_value(d, name);
            }
            let here: Vec<&ReceiverBinding> = records
                .iter()
                .copied()
                .filter(|b| rv.innermost_def(b.byte) == level)
                .collect();
            let locals = if LOCALS_TABLE.contains(&lang) {
                rv.locals_of(name)
                    .iter()
                    .filter(|l| !l.param && rv.innermost_def(local_at(l)) == level)
                    .count()
            } else {
                0
            };
            if here.is_empty() && locals == 0 {
                continue;
            }
            if here.len() != 1 || locals > 1 {
                return self.self_reassigned(name, &here, locals, n == 0, at, depth);
            }
            let b = here[0];
            // In the scope of the use, the binding comes first.
            if n == 0 && b.end_byte > at {
                return None;
            }
            return self.binding_value(b, depth + 1);
        }
        if IMPLICIT_THIS.contains(&lang) {
            let owner = rv.owner_at(at)?;
            return self.field_value(&owner, None, name, depth + 1);
        }
        None
    }

    /// Several bindings of `name` in one scope, every one after the first
    /// a call through the name itself (`q = select(T)` … `q = q.where(c)`):
    /// whichever ran last, the name holds the first binding's value or a
    /// result of the library's own methods on it, so it is that value's
    /// library. Every later binding must be such a reassignment whose calls
    /// left the tree, and no other write of the name may be in the scope.
    fn self_reassigned(
        &mut self,
        name: &str,
        here: &[&ReceiverBinding],
        locals: usize,
        use_scope: bool,
        at: u32,
        depth: u32,
    ) -> Option<Value> {
        let mut here = here.to_vec();
        here.sort_by_key(|b| b.byte);
        let (first, later) = here.split_first()?;
        // A local per binding at most: no other declaration of the name.
        if later.is_empty() || locals > here.len() || (use_scope && first.end_byte > at) {
            return None;
        }
        let origin = self.binding_value(first, depth + 1)?;
        let Value::Lib(o) = &origin else { return None };
        let lang = self.rv.lang;
        for b in later {
            // `p = p / "x"`, `p /= "x"`: an operator its type defines to
            // return the type.
            let Some(chain) = parse_chain(lang, &b.value) else {
                if b.declared.is_empty()
                    && b.byte >= first.end_byte
                    && self.reassigned_by_operator(name, o, &b.value)
                {
                    continue;
                }
                return None;
            };
            if chain.new
                || chain.head != name
                || !b.declared.is_empty()
                || b.byte < first.end_byte
                || !chain.links.contains(&Link::Call)
            {
                return None;
            }
            match self.apply_links(
                origin.clone(),
                &chain.links,
                Span::Bytes(b.byte, b.end_byte),
                depth + 1,
            )? {
                Value::Lib(v) if v.library == o.library && v.kind == o.kind => {}
                _ => return None,
            }
        }
        Some(origin)
    }

    /// Whether `value` is `name OP …` (`p / "x"`, `p.parent / "x"`), `name`
    /// holding `o`, through a `RECEIVER_TYPE_PRESERVING_OPERATORS` row of
    /// `o`'s type.
    fn reassigned_by_operator(&self, name: &str, o: &Origin, value: &str) -> bool {
        let lang = self.rv.lang;
        if !has_operator_rows(lang) {
            return false;
        }
        let Some((left, ops)) = split_operators(value) else {
            return false;
        };
        let Some(chain) = parse_chain(lang, &left) else {
            return false;
        };
        let Some((row, _)) = preserving_row(lang, o) else {
            return false;
        };
        !chain.new
            && chain.head == name
            && same_type_suffix(row, &chain.links)
            && ops.iter().all(|op| row.operators.contains(&op.as_str()))
            && row.needs_import.is_none_or(|(n, module)| {
                self.ctx
                    .binds
                    .get(n)
                    .is_some_and(|b| b.module.starts_with(module))
            })
    }

    fn param_value(&mut self, def: usize, name: &str) -> Option<Value> {
        let ty = self.rv.param_type(def, name)?;
        self.type_value(&ty)
    }

    /// The value a field of an in-tree type holds, read in this file, else
    /// where the type or the in-tree base it inherits the field from is
    /// declared.
    fn field_value(
        &mut self,
        owner: &str,
        file: Option<FileId>,
        field: &str,
        depth: u32,
    ) -> Option<Value> {
        if file.is_none_or(|f| f == self.rv.facts.file) {
            let key = format!("this.{field}");
            let recorded = self
                .rv
                .by_target
                .get(key.as_str())
                .is_some_and(|v| v.iter().any(|b| b.owner == owner));
            let v = self.own_field_value(owner, field, depth);
            if v.is_some() || recorded {
                return v;
            }
        }
        self.cross?.member(self.rv.facts, owner, file, field, false)
    }

    /// The value a field of an in-tree type holds: its declared type, or
    /// the one value every assignment of it in this file gives it.
    fn own_field_value(&mut self, owner: &str, field: &str, depth: u32) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        let key = format!("this.{field}");
        if !self.visited.insert((key.clone(), u32::MAX)) {
            return None;
        }
        let rv = self.rv;
        let mut recs: Vec<&ReceiverBinding> = rv
            .by_target
            .get(key.as_str())
            .into_iter()
            .flatten()
            .copied()
            .filter(|b| b.owner == owner)
            .collect();
        if IMPLICIT_THIS.contains(&rv.lang) {
            // A bare assignment in a method of the type writes the field,
            // unless the method has a parameter or a local of that name.
            let plain = rv.by_target.get(field).map(Vec::as_slice).unwrap_or(&[]);
            recs.extend(plain.iter().copied().filter(|b| {
                if b.decl || b.owner != owner {
                    return false;
                }
                let def = rv.innermost_def(b.byte);
                let declared_here = plain
                    .iter()
                    .any(|o| o.decl && rv.innermost_def(o.byte) == def);
                let local_here = rv
                    .locals_of(field)
                    .iter()
                    .any(|l| rv.innermost_def(local_at(l)) == def);
                let param = def.is_some_and(|d| rv.has_param(d, field));
                !declared_here && !local_here && !param
            }));
        }
        if recs.is_empty() {
            return None;
        }
        let declared: Vec<&str> = recs
            .iter()
            .map(|b| b.declared.as_str())
            .filter(|d| !d.is_empty())
            .collect();
        if let Some(first) = declared.first() {
            if declared.iter().any(|d| d != first) {
                return None;
            }
            return self.type_value(first);
        }
        let mut agreed: Option<Value> = None;
        for b in recs {
            // A declaration with no value (`private $client;`) or a null
            // one holds nothing yet.
            if b.value.is_empty() || is_null(&b.value) {
                continue;
            }
            let v = self.binding_value(b, depth + 1)?;
            let declares = |is: &dyn Fn(&str) -> bool| match &v {
                Value::Lib(o) => o
                    .path
                    .last()
                    .is_some_and(|p| is(last_segment(p).trim_end_matches("(…)"))),
                _ => false,
            };
            // Python: a class attribute may only declare what an object's
            // attribute holds (`payload = models.JSONField()`).
            if rv.lang == "python"
                && let Value::Lib(o) = &v
                && rv.owner_at(b.byte).as_deref() != Some(owner)
                && !declares(&cgg_core::stdlib::is_python_relation_field)
                && (declares(&cgg_core::stdlib::is_python_field_declaration)
                    || self
                        .cross
                        .is_none_or(|c| c.declares_fields(rv.facts, owner, &o.library)))
            {
                return None;
            }
            match &agreed {
                None => agreed = Some(v),
                Some(a) if *a == v => {}
                Some(_) => return None,
            }
        }
        agreed
    }

    /// The value one binding gives its name.
    fn binding_value(&mut self, b: &ReceiverBinding, depth: u32) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        if !b.declared.is_empty()
            && let Some(v) = self.type_value(&b.declared)
        {
            return Some(v);
        }
        if b.value.is_empty() || is_null(&b.value) {
            return None;
        }
        let span = Span::Bytes(b.byte, b.end_byte);
        let Some(chain) = parse_chain(self.lang(), &b.value) else {
            return self.operator_value(&b.value, b.byte, span, depth);
        };
        let saved = self.visited.clone();
        if let Some(v) = self.chain_value(&chain, b.byte, span, depth) {
            return Some(match v {
                Value::Awaitable(v) if b.value.starts_with("await ") => *v,
                v => v,
            });
        }
        self.visited = saved;
        self.same_type_member_value(&chain, b.byte, span, depth)
    }

    /// The value of a declared type: a library's when an import binds its
    /// head, an in-tree type's when the tree declares it.
    fn type_value(&mut self, raw: &str) -> Option<Value> {
        let lang = self.lang().to_string();
        let t = cgg_core::declared_type(&lang, raw)?;
        let mut t = cgg_core::js_array_type(&lang, t).unwrap_or(t).trim();
        for p in [
            "&mut ", "&", "*", "mut ", "dyn ", "impl ", "?", "^", "const ",
        ] {
            t = t.trim_start_matches(p).trim_start();
        }
        let t = t.trim_end_matches(['?', '!', '*', '&']).trim();
        // A generic type is its outer type; a Rust one is a wrapper or a
        // container, whose methods are not the argument's.
        if t.contains(['<', '[', '(', '{', '|', ' ', ',']) {
            if lang == "rust" {
                // `Lazy<Client>` derefs to `Client`; any other wrapper or
                // container is not its argument.
                let (outer, inner) = t.split_once('<')?;
                let outer = outer.rsplit(':').next().unwrap_or(outer).trim();
                let inner = inner.trim().strip_suffix('>')?;
                if cgg_core::rust_types::LAZY_DEREF_WRAPPERS.contains(&outer)
                    && !inner.contains(',')
                {
                    return self.type_value(inner);
                }
                return None;
            }
            // An array (`Hub[]`, `Map<K, V>[]`) is the language's own.
            if matches!(
                lang.as_str(),
                "java" | "javascript" | "typescript" | "csharp"
            ) && t.ends_with(']')
            {
                return None;
            }
            let outer = t.split(['<', '[']).next().unwrap_or("").trim();
            if outer.is_empty() || outer.contains(['(', '{', '|', ' ', ',']) {
                return None;
            }
            return self.type_value(outer);
        }
        let segs: Vec<&str> = t
            .split(['.', ':', '\\'])
            .filter(|s| !s.is_empty())
            .collect();
        let (head, last) = (*segs.first()?, *segs.last()?);
        if let Some(b) = self.ctx.binds.get(head)
            && b.class != Class::Internal
        {
            let kind = match b.class {
                Class::Stdlib => ExternalKind::Stdlib,
                Class::System => ExternalKind::System,
                _ => ExternalKind::ThirdParty,
            };
            let library = library_of(&lang, &b.module, b.class);
            let exported = self.ctx.members.get(head).map_or(last, String::as_str);
            let named = if segs.len() == 1 { exported } else { last };
            if cgg_core::stdlib::is_receiver_opaque_type(&lang, &library, named) {
                return None;
            }
            return Some(Value::Lib(Origin {
                kind,
                library,
                module: b.module.clone(),
                evidence: ExternalEvidence::TypedReceiver,
                path: vec![if segs.len() == 1 {
                    self.exported_head(last, b.module_binding)
                } else {
                    last.to_string()
                }],
            }));
        }
        // Java: a type a whole-package import supplies.
        if segs.len() == 1
            && !self.ctx.binds.contains_key(head)
            && let Some((module, class)) = self.ctx.wildcard_type(head)
        {
            let kind = match class {
                Class::Stdlib => ExternalKind::Stdlib,
                Class::System => ExternalKind::System,
                _ => ExternalKind::ThirdParty,
            };
            return Some(Value::Lib(Origin {
                kind,
                library: library_of(&lang, &module, class),
                module,
                evidence: ExternalEvidence::TypedReceiver,
                path: vec![last.to_string()],
            }));
        }
        // Any other one-word type is the program's (or unknown): only the
        // fields this file records for a type of that name are followed.
        (segs.len() == 1).then(|| Value::Tree(last.to_string(), None))
    }
}

// ---- Operator results ---------------------------------------------------
//
// `d = Path.cwd() / name` holds a `Path`: pathlib defines `/` to return
// one. A value written as an operator expression is read only through a
// `RECEIVER_TYPE_PRESERVING_OPERATORS` row: its left operand must be a
// value of one of the row's types, made by the row's library, and every
// operator at the top level must be one the row lists. Anything else
// (`a + b` on values of unknown types, a conditional, a comparison)
// stays unread.

impl Receivers<'_> {
    /// The origin of a parenthesized operator receiver written at the call
    /// (`(d / "a").write_text(…)`).
    fn operator_receiver(
        &self,
        ctx: &FileCtx,
        c: &AuditUnresolvedCall,
        written: &str,
        cross: bool,
    ) -> Option<Origin> {
        if !has_operator_rows(self.lang) {
            return None;
        }
        let w = written.trim();
        if !w.starts_with('(') {
            return None;
        }
        let close = closing_paren_outside_quotes(w)?;
        let rest = cgg_lang::receiver_bindings::normalize_value(&w[close + 1..]);
        let links = finish(false, String::new(), None, &rest)?.links;
        let mut f = Follow {
            rv: self,
            ctx,
            visited: HashSet::new(),
            cross: if cross { self.cross } else { None },
        };
        let span = Span::Near((c.site_line, c.site_byte));
        let v = f.operator_value(&w[1..close], c.site_byte, span, 0)?;
        match f.apply_links(v, &links, span, 0)? {
            Value::Lib(o) if !o.path.is_empty() => Some(o),
            _ => None,
        }
    }
}

impl Follow<'_, '_> {
    /// The value of `left OP right OP …`, read through the row of
    /// `RECEIVER_TYPE_PRESERVING_OPERATORS` the left operand's value
    /// matches: a value of the row's type, `operator-result-receiver`.
    fn operator_value(
        &mut self,
        expr: &str,
        at: u32,
        span: Span,
        depth: u32,
    ) -> Option<Value> {
        let lang = self.rv.lang;
        if !has_operator_rows(lang) {
            return None;
        }
        let normalized = cgg_lang::receiver_bindings::normalize_value(expr);
        let (left, ops) = split_operators(&normalized)?;
        let chain = parse_chain(lang, &left)?;
        if chain.new && !NEW_CONSTRUCTS.contains(&lang) {
            return None;
        }
        let (mut o, row, ty) = self.typed_operand(&chain, at, span, depth)?;
        if !ops.iter().all(|op| row.operators.contains(&op.as_str())) {
            return None;
        }
        if let Some((name, module)) = row.needs_import
            && !self
                .ctx
                .binds
                .get(name)
                .is_some_and(|b| b.module.starts_with(module))
        {
            return None;
        }
        o.evidence = ExternalEvidence::OperatorResultReceiver;
        o.path = vec![ty];
        Some(Value::Lib(o))
    }

    /// A binding to a member a `RECEIVER_TYPE_PRESERVING_OPERATORS` row
    /// says returns its own type (`TOP = Path(__file__).resolve().parent`),
    /// which the payload rule stops elsewhere: a value of that type, its
    /// evidence the operand's own.
    fn same_type_member_value(
        &mut self,
        chain: &Chain,
        at: u32,
        span: Span,
        depth: u32,
    ) -> Option<Value> {
        let lang = self.rv.lang;
        if !chain
            .links
            .iter()
            .any(|l| matches!(l, Link::Member(m) if is_same_type_member(lang, m)))
        {
            return None;
        }
        let (mut o, _, ty) = self.typed_operand(chain, at, span, depth)?;
        o.path = vec![ty];
        Some(Value::Lib(o))
    }

    /// The left operand as a value of a row's type: the chain itself, or
    /// a prefix of it followed by members the row says return the type
    /// (`Path(p).parent`, read past the payload rule that stops `parent`
    /// elsewhere).
    fn typed_operand(
        &mut self,
        chain: &Chain,
        at: u32,
        span: Span,
        depth: u32,
    ) -> Option<(Origin, &'static TypePreservingOperator, String)> {
        let lang = self.rv.lang;
        for k in (0..=chain.links.len()).rev() {
            let suffix = &chain.links[k..];
            // A suffix opens with a member some row says returns its own
            // type; any other split cannot match, and following its
            // prefix is wasted work.
            if let Some(first) = suffix.first()
                && !matches!(first, Link::Member(m) if is_same_type_member(lang, m))
            {
                continue;
            }
            let prefix = Chain {
                new: chain.new,
                head: chain.head.clone(),
                links: chain.links[..k].to_vec(),
            };
            let saved = self.visited.clone();
            let value = self.chain_value(&prefix, at, span, depth);
            self.visited = saved;
            let Some(Value::Lib(o)) = value else { continue };
            let Some((row, ty)) = preserving_row(lang, &o) else {
                continue;
            };
            if same_type_suffix(row, suffix) {
                return Some((o.clone(), row, ty.to_string()));
            }
        }
        None
    }
}

/// The `RECEIVER_TYPE_PRESERVING_OPERATORS` row of the type `o` is a value
/// of, and that type: every member it was followed through returns it.
fn preserving_row<'o>(
    lang: &str,
    o: &'o Origin,
) -> Option<(&'static TypePreservingOperator, &'o str)> {
    let ty = last_segment(o.path.first()?);
    let row = RECEIVER_TYPE_PRESERVING_OPERATORS
        .iter()
        .find(|r| r.lang == lang && r.library == o.library && r.types.contains(&ty))?;
    o.path[1..]
        .iter()
        .all(|p| row.same_type_members.contains(&p.trim_end_matches("(…)")))
        .then_some((row, ty))
}

/// Whether `links` are members of the row's type, called or read, that
/// return the type.
fn same_type_suffix(row: &TypePreservingOperator, links: &[Link]) -> bool {
    let mut prev_member = false;
    links.iter().all(|l| match l {
        Link::Member(m) if row.same_type_members.contains(&m.as_str()) => {
            prev_member = true;
            true
        }
        Link::Call => std::mem::take(&mut prev_member),
        _ => false,
    })
}

/// Whether a `RECEIVER_TYPE_PRESERVING_OPERATORS` row of `lang` lists
/// `member` as returning its own type.
fn is_same_type_member(lang: &str, member: &str) -> bool {
    RECEIVER_TYPE_PRESERVING_OPERATORS
        .iter()
        .any(|r| r.lang == lang && r.same_type_members.contains(&member))
}

/// Whether `RECEIVER_TYPE_PRESERVING_OPERATORS` has a row for `lang`.
fn has_operator_rows(lang: &str) -> bool {
    RECEIVER_TYPE_PRESERVING_OPERATORS
        .iter()
        .any(|r| r.lang == lang)
}

/// The last `.`/`::` segment of a path element, without a call's `(…)`.
fn last_segment(s: &str) -> &str {
    let s = s.trim_end_matches("(…)");
    s.rsplit(['.', ':']).next().unwrap_or(s)
}

/// A normalized value split at its top-level operators: the left operand
/// and the operators, or `None` when it holds none, or an operand that is
/// not one word (`x if y else z`, `not a`, `await b`).
fn split_operators(normalized: &str) -> Option<(String, Vec<String>)> {
    const OP: &[char] = &[
        '+', '-', '*', '/', '%', '@', '<', '>', '=', '!', '&', '|', '^', '~',
    ];
    // Member operators are part of an operand.
    let s = normalized
        .replace("?.", ".")
        .replace("!!.", ".")
        .replace("!.", ".")
        .replace("->", ".");
    let mut operands: Vec<String> = vec![String::new()];
    let mut ops: Vec<String> = Vec::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            operands.last_mut()?.push(c);
            continue;
        }
        if matches!(c, '"' | '\'' | '`') {
            quote = Some(c);
            operands.last_mut()?.push(c);
        } else if OP.contains(&c) {
            let mut op = c.to_string();
            while let Some(&n) = chars.peek()
                && OP.contains(&n)
            {
                op.push(n);
                chars.next();
            }
            ops.push(op);
            operands.push(String::new());
        } else {
            operands.last_mut()?.push(c);
        }
    }
    if ops.is_empty() || quote.is_some() {
        return None;
    }
    let mut out = Vec::with_capacity(operands.len());
    for o in &operands {
        let o = o.trim();
        if o.is_empty() || o.contains(char::is_whitespace) && !quoted_whole(o) {
            return None;
        }
        out.push(o.to_string());
    }
    Some((out.swap_remove(0), ops))
}

/// Whether an operand is one string literal (`"a b"`), whose spaces are
/// its own.
fn quoted_whole(o: &str) -> bool {
    let o = o.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    o.len() >= 2
        && matches!(o.chars().next(), Some('"' | '\'' | '`'))
        && o.ends_with(o.chars().next().unwrap_or('"'))
}

/// The index of the `)` closing the `(` that starts `s`, skipping quoted
/// text.
fn closing_paren_outside_quotes(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' | '`' => quote = Some(c),
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// A function taken out of a library by name that is one of its
/// `RECEIVER_FACTORY_FUNCTIONS` (`from sqlalchemy import create_engine`,
/// then `create_engine(url)`): its result is the library's own object.
fn is_library_factory(lang: &str, library: &str, callee: &str, members: &[&str]) -> bool {
    members.is_empty()
        && RECEIVER_FACTORY_FUNCTIONS.iter().any(|(l, lib, names)| {
            *l == lang && *lib == library && names.contains(&callee)
        })
}

// ---- Context managers ----------------------------------------------------

/// What `with E as x` binds `x` to, `o` being `E.__enter__` (the binding's
/// value is written `E.__enter__(…)`): `E`'s own library value when `E`'s
/// last call or construction is one of `RECEIVER_CONTEXT_MANAGERS`, which
/// enter as an object of the library that made them; nothing otherwise.
fn entered(lang: &str, mut o: Origin) -> Option<Origin> {
    if !o
        .path
        .last()
        .is_some_and(|m| matches!(m.as_str(), "__enter__" | "__aenter__"))
    {
        return None;
    }
    o.path.pop();
    let cm = o.path.last()?;
    let constructed =
        o.evidence == ExternalEvidence::ConstructedReceiver && o.path.len() == 1;
    if !(cm.ends_with("(…)") || constructed) {
        return None;
    }
    is_receiver_context_manager(lang, &o.library, last_segment(cm)).then_some(o)
}

/// Languages whose parameters are written name first, then `: Type`
/// and `= default` (Python, JS/TS, Kotlin, Scala, Swift, Rust).
const NAME_FIRST_PARAMS: &[&str] = &[
    "python",
    "javascript",
    "typescript",
    "kotlin",
    "scala",
    "swift",
    "rust",
];

/// The part of one name-first parameter before its annotation or default
/// (`base` of `base: Path = Path.cwd()`; `{a, b}` of `{a, b}: Props`).
fn param_name_part(p: &str) -> &str {
    let mut depth = 0i32;
    for (i, c) in p.char_indices() {
        match c {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' | '>' => depth -= 1,
            ':' | '=' if depth == 0 => return &p[..i],
            _ => {}
        }
    }
    p
}

/// Where a local is declared: its declaration when the table records it,
/// else the start of its scope (inside the same definition).
fn local_at(l: &LocalBinding) -> u32 {
    if l.decl_byte > 0 {
        l.decl_byte
    } else {
        l.start_byte
    }
}

/// Whether a call written `segments` (`ffi`, `load`) is one of the
/// language's library-load APIs (`LIBRARY_LOAD_APIS`), compared on
/// whole trailing segments.
/// Whether `head` is a Python alias of the module it binds (`ET` for
/// `import xml.etree.ElementTree as ET`): the module path already names
/// it. Elsewhere a capitalized binding names a type or a default export
/// (`import Redis from "ioredis"`), which the symbol keeps.
fn module_alias(lang: &str, module: &str, head: &str) -> bool {
    lang == "python"
        && module
            .rsplit(['.', ':', '/', '\\'])
            .next()
            .is_some_and(|last| last != head)
}

/// Whether a chained call (`qual` its receiver as written, `name` the
/// method) reads a value that is no longer the head library's object: a
/// method the language gives every value (`RECEIVER_UNIVERSAL_METHODS`),
/// or a chain through a call that returns plain data
/// (`h.digest("hex").padStart(8)`, `RECEIVER_PLAIN_DATA_METHODS`). A
/// module's own first call is judged by `RECEIVER_DATA_FUNCTIONS`
/// (`json.loads(s).get(k)`), so `requests.get(u).json()` stays requests'.
/// Element accessors (`get`, `first`) do not stop a chain: they are a
/// fluent API's own verbs as often (`request(app).get(u).expect(200)`).
pub(super) fn chain_leaves_library(
    lang: &str,
    library: &str,
    module: &str,
    qual: &str,
    name: &str,
    module_binding: bool,
) -> bool {
    let promises = js(lang) && is_js_promise_library(library);
    let promise_method = promises && is_js_promise_method(name);
    if is_receiver_universal_method(lang, name) && !promise_method {
        return true;
    }
    let Some(chain) = parse_chain(lang, qual) else {
        return promise_method;
    };
    let mut members = 0usize;
    let mut calls = 0usize;
    let mut last: Option<&str> = None;
    for (i, link) in chain.links.iter().enumerate() {
        match link {
            Link::Member(m) => {
                if calls > 0
                    && chain.links.get(i + 1) != Some(&Link::Call)
                    && member_leaves_library(lang, library, m)
                {
                    return true;
                }
                members += 1;
                last = Some(m.as_str());
            }
            Link::Call => {
                let callee = last.unwrap_or(chain.head.as_str());
                if is_receiver_passthrough_method(lang, callee) {
                    last = None;
                    continue;
                }
                // A module's data function (`json.loads`), never a type's
                // or an alias's parser (`Instant.parse`, `ET.parse`).
                let module_call = calls == 0
                    && module_binding
                    && members <= 1
                    && !chain.head.starts_with(char::is_uppercase);
                let data = if promise_method
                    && !returns_js_library_promise(library, callee)
                    && chain.links[i + 1..].iter().all(|l| *l != Link::Call)
                    && !matches!(chain.links.last(), Some(Link::Member(m)) if m == "promise")
                {
                    // `Promise.promisify(f).then`: no promise of its own.
                    true
                } else if module_call {
                    RECEIVER_DATA_FUNCTIONS.contains(&callee)
                } else if (promises && is_js_promise_method(callee))
                    || (calls > 0
                        && is_receiver_library_object_method(
                            lang, library, module, callee,
                        ))
                {
                    false
                } else {
                    RECEIVER_PLAIN_DATA_METHODS.contains(&callee)
                        || is_receiver_universal_method(lang, callee)
                };
                if data {
                    return true;
                }
                calls += 1;
                last = None;
            }
            Link::Index => {}
        }
    }
    false
}

/// Whether reading member `m` (never called) of a value `library` made
/// leaves that library: the member's type is its own (`Path(p).stem` is a
/// `str`), and nothing says it is the library's unless a table does
/// (`RECEIVER_TYPE_PRESERVING_OPERATORS`' same-type members,
/// `RECEIVER_LIBRARY_MEMBERS`). In Ruby and Scala such a member is a
/// method call without its parentheses, judged like any other call.
fn member_leaves_library(lang: &str, library: &str, m: &str) -> bool {
    // Rust's `.await` reads no member.
    if lang == "rust" && m == "await" {
        return false;
    }
    if matches!(lang, "ruby" | "scala") {
        return RECEIVER_PAYLOAD_MEMBERS.contains(&m);
    }
    !(cgg_core::stdlib::is_receiver_library_member(lang, library, m)
        || RECEIVER_TYPE_PRESERVING_OPERATORS.iter().any(|r| {
            r.lang == lang && r.library == library && r.same_type_members.contains(&m)
        }))
}

pub(super) fn is_library_load(lang: &str, segments: &[&str]) -> bool {
    LIBRARY_LOAD_APIS
        .iter()
        .filter(|(l, _)| *l == lang)
        .flat_map(|(_, apis)| apis.iter())
        .any(|api| {
            let parts: Vec<&str> = api
                .split(['.', ':', '/'])
                .filter(|p| !p.is_empty())
                .collect();
            parts.len() <= segments.len()
                && segments[segments.len() - parts.len()..] == parts[..]
        })
}

/// The spans a file's `this` scopes give (see
/// `cgg_core::ReceiverBinding::target`), as the byte each reading starts
/// at. Scopes nest and never cross.
fn this_scopes(facts: &FileFacts) -> Vec<(u32, bool)> {
    let mut scopes: Vec<(u32, u32, bool)> = facts
        .receiver_bindings
        .iter()
        .filter(|b| b.target == "this")
        .map(|b| (b.byte, b.end_byte, b.value == "function"))
        .collect();
    scopes.sort_by_key(|&(start, end, _)| (start, std::cmp::Reverse(end)));
    let mut out: Vec<(u32, bool)> = Vec::new();
    let mut open: Vec<(u32, bool)> = Vec::new();
    let close = |open: &mut Vec<(u32, bool)>, out: &mut Vec<(u32, bool)>, to: u32| {
        while let Some(&(end, _)) = open.last().filter(|(end, _)| *end <= to) {
            open.pop();
            out.push((end, open.last().is_some_and(|o| o.1)));
        }
    };
    for (start, end, rebound) in scopes {
        close(&mut open, &mut out, start);
        out.push((start, rebound));
        open.push((end, rebound));
    }
    close(&mut open, &mut out, u32::MAX);
    out
}

/// A value that is an import (`require("m")`, `import("m")`).
fn is_import_call(v: &str) -> bool {
    [
        "require(",
        "import(",
        "__import__(",
        "@import(",
        "require_relative(",
    ]
    .iter()
    .any(|p| v.starts_with(p))
}

/// Whether a method's result is the program's data rather than another
/// object of the library: an element or payload accessor (`q.get()`,
/// `r.json()`, `resp.getBody()`).
fn returns_data(lang: &str, library: &str, name: &str) -> bool {
    if is_receiver_passthrough_method(lang, name) {
        return false;
    }
    if RECEIVER_ELEMENT_ACCESSORS.contains(&name)
        || RECEIVER_PAYLOAD_MEMBERS.contains(&name)
        || is_receiver_universal_method(lang, name)
        || cgg_core::stdlib::is_library_element_accessor(lang, library, name)
    {
        return true;
    }
    // `getBody`, `get_data`: a getter of a payload member.
    let rest = name
        .strip_prefix("get_")
        .or_else(|| name.strip_prefix("get"))
        .unwrap_or("");
    let mut chars = rest.chars();
    let member = match chars.next() {
        Some(c) => c.to_lowercase().chain(chars).collect::<String>(),
        None => return false,
    };
    RECEIVER_PAYLOAD_MEMBERS.contains(&member.as_str())
}

fn is_null(v: &str) -> bool {
    matches!(
        v.trim(),
        "None" | "null" | "nil" | "undefined" | "NULL" | "nullptr"
    )
}

/// The index of the bracket closing the one at `open`.
fn matching(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let (o, c) = match bytes.get(open)? {
        b'(' => (b'(', b')'),
        b'[' => (b'[', b']'),
        b'{' => (b'{', b'}'),
        b'<' => (b'<', b'>'),
        _ => return None,
    };
    let mut depth = 0i32;
    for (i, &ch) in bytes.iter().enumerate().skip(open) {
        if ch == o {
            depth += 1;
        } else if ch == c {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// Read a receiver or value as a chain, or `None` for anything that is
/// not one (an operator, a literal, a lambda, a conditional).
fn parse_chain(lang: &str, raw: &str) -> Option<Chain> {
    let mut s = cgg_lang::receiver_bindings::normalize_value(raw);
    if s.is_empty() {
        return None;
    }
    // Wrappers that leave the value as it is.
    loop {
        let before = s.len();
        for p in ["await ", "try! ", "try? ", "try ", "yield "] {
            if let Some(r) = s.strip_prefix(p) {
                s = r.trim_start().to_string();
            }
        }
        for suf in [".await", "?", "!!", "!"] {
            if let Some(r) = s.strip_suffix(suf) {
                s = r.to_string();
            }
        }
        if lang == "rust" {
            for suf in [".unwrap(…)", ".expect(…)", ".clone(…)", ".await"] {
                if let Some(r) = s.strip_suffix(suf) {
                    s = r.to_string();
                }
            }
        }
        if s.len() == before {
            break;
        }
    }
    let mut new = false;
    if let Some(r) = s.strip_prefix("new ") {
        new = true;
        s = r.trim_start().to_string();
    }
    // One member operator for every language.
    let s = s
        .replace("?.", ".")
        .replace("!!.", ".")
        .replace("!.", ".")
        .replace("->", ".")
        .replace("::", ".");
    // A Lua method call (`q:where(…)`) is a member call.
    let s = if lang == "lua" {
        s.replace(':', ".")
    } else {
        s
    };
    let s = s.trim_start_matches('.');
    let mut rest = s;
    // The head.
    let head: String = match lang {
        "php" => {
            let r = rest.strip_prefix('$').unwrap_or(rest);
            rest = r;
            take_ident(&mut rest)?
        }
        "ruby" => {
            if let Some(r) = rest.strip_prefix('@') {
                if r.starts_with('@') {
                    return None;
                }
                rest = r;
                let f = take_ident(&mut rest)?;
                return finish(new, "this".into(), Some(f), rest);
            }
            take_ident(&mut rest)?
        }
        _ => take_ident(&mut rest)?,
    };
    let head = match (lang, head.as_str()) {
        ("python" | "swift" | "rust" | "lua", "self") | (_, "this") => "this".to_string(),
        (_, "self") => return None,
        _ => head,
    };
    finish(new, head, None, rest)
}

fn finish(
    new: bool,
    head: String,
    first: Option<String>,
    mut rest: &str,
) -> Option<Chain> {
    let mut links = Vec::new();
    if let Some(f) = first {
        links.push(Link::Member(f));
    }
    loop {
        // Generic arguments before a call or a path step (`::<T>`,
        // `Foo<Bar>(`) are not links.
        if rest.starts_with('<') {
            let close = matching(rest, 0)?;
            rest = &rest[close + 1..];
            continue;
        }
        if let Some(r) = rest.strip_prefix("(…)") {
            links.push(Link::Call);
            rest = r;
        } else if let Some(r) = rest.strip_prefix("{…}") {
            // A trailing lambda is a call's argument.
            if links.last() != Some(&Link::Call) {
                links.push(Link::Call);
            }
            rest = r;
        } else if let Some(r) = rest.strip_prefix("[…]") {
            links.push(Link::Index);
            rest = r;
        } else if let Some(r) = rest.strip_prefix('.') {
            rest = r;
            let m = take_ident(&mut rest)?;
            links.push(Link::Member(m));
        } else if rest.is_empty() {
            break;
        } else {
            return None;
        }
    }
    Some(Chain { new, head, links })
}

fn take_ident(rest: &mut &str) -> Option<String> {
    let end = rest
        .char_indices()
        .find(|&(_, c)| !(c.is_alphanumeric() || c == '_'))
        .map_or(rest.len(), |(i, _)| i);
    if end == 0 || rest.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let id = rest[..end].to_string();
    *rest = &rest[end..];
    Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chain(lang: &str, s: &str) -> Option<(bool, String, Vec<Link>)> {
        parse_chain(lang, s).map(|c| (c.new, c.head, c.links))
    }

    fn m(s: &str) -> Link {
        Link::Member(s.into())
    }

    #[test]
    fn operators_split_only_into_one_word_operands() {
        let ops = |s: &str| split_operators(s);
        assert_eq!(
            ops("Path.cwd(…) / names[…]"),
            Some(("Path.cwd(…)".into(), vec!["/".into()]))
        );
        assert_eq!(
            ops("d / \"a b\" / \"c/d\""),
            Some(("d".into(), vec!["/".into(), "/".into()]))
        );
        assert_eq!(
            ops("Instant::now(…) + Duration::from_secs(…)"),
            Some(("Instant::now(…)".into(), vec!["+".into()]))
        );
        assert_eq!(ops("x!!.p / \"a\""), Some(("x.p".into(), vec!["/".into()])));
        assert_eq!(ops("d // 2").map(|(_, o)| o), Some(vec!["//".into()]));
        assert_eq!(ops("p / \"a\" if c else q"), None);
        assert_eq!(ops("-x"), None);
        assert_eq!(ops("a.b(…)"), None);
        assert_eq!(ops("not a / b"), None);
    }

    #[test]
    fn name_first_parameters_bind_their_names_only() {
        assert_eq!(param_name_part("base: Path"), "base");
        assert_eq!(param_name_part("x: Dict[str, int] = {}"), "x");
        assert_eq!(param_name_part("y = Foo()"), "y ");
        assert_eq!(param_name_part("{a, b}: Props"), "{a, b}");
        assert_eq!(param_name_part("*args"), "*args");
        assert_eq!(closing_paren_outside_quotes("(d / \")\").x"), Some(8));
    }

    #[test]
    fn chains_read_every_language_shape() {
        assert_eq!(
            chain("python", "psycopg2.connect('d')"),
            Some((false, "psycopg2".into(), vec![m("connect"), Link::Call]))
        );
        assert_eq!(
            chain("python", "self._c"),
            Some((false, "this".into(), vec![m("_c")]))
        );
        assert_eq!(
            chain("javascript", "new fancyjs.Hub()"),
            Some((true, "fancyjs".into(), vec![m("Hub"), Link::Call]))
        );
        assert_eq!(
            chain("php", "$this->client->get('u')"),
            Some((
                false,
                "this".into(),
                vec![m("client"), m("get"), Link::Call]
            ))
        );
        assert_eq!(
            chain("ruby", "@c"),
            Some((false, "this".into(), vec![m("c")]))
        );
        assert_eq!(
            chain("rust", "reqwest::Client::new().await?"),
            Some((
                false,
                "reqwest".into(),
                vec![m("Client"), m("new"), Link::Call]
            ))
        );
        assert_eq!(
            chain("kotlin", "ok!!.newBuilder()"),
            Some((false, "ok".into(), vec![m("newBuilder"), Link::Call]))
        );
        assert_eq!(
            chain("typescript", "new Map<string, Hub>()"),
            Some((true, "Map".into(), vec![Link::Call]))
        );
        assert_eq!(
            chain("python", "await g.h()"),
            Some((false, "g".into(), vec![m("h"), Link::Call]))
        );
        assert_eq!(chain("python", "a + b"), None);
        assert_eq!(chain("python", "'x'.join(y)"), None);
        assert_eq!(chain("python", "x if y else z"), None);
        assert_eq!(chain("ruby", "@@count"), None);
    }
}
