//! TypeScript `namespace` members: which callable a call through a
//! namespace names.
//!
//! `A.B.f()`, `new A.B.C()`, `A.B.C.m()` and, inside `namespace A.B`, a
//! bare `f()` are settled by scope, as the compiler does it: the innermost
//! enclosing block declaring the name, then the blocks around it, then the
//! file, then the namespaces of script files, which are global. Blocks of
//! one path merge; a block sees its own names and the exported names of the
//! others. The answer goes on the reference ([`FileFacts::ns_calls`]), which
//! the intra-file and cross-file linkers bind as it stands. A namespace the
//! file imports (`import { A } from './a'`) is the module lookup's
//! (`modules`), which asks [`FileNamespaces`] what an export path may reach.

use std::collections::{HashMap, HashSet};

use cgg_core::{
    DefRecord, DefVariant, FileFacts, NsCall, NsHidden, RefRecord, TsMemberKind, TsScope,
    TsScopeMember,
};

/// Alias chains (`import P = A.B`) followed before giving up.
const MAX_ALIASES: u8 = 8;

/// Where a namespace's blocks are looked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Space<'a> {
    /// One module file's own.
    File(usize),
    /// The script files' of one npm package (empty: of no package), which
    /// share the global scope.
    Global(&'a str),
}

/// One namespace block: its file and its index in that file's scopes.
type Block = (usize, usize);

/// Where a path written in code leads.
enum Path<'a> {
    /// A namespace, or a class one holds, by full path.
    At(Space<'a>, String),
    /// A name on the way is declared but not exported.
    Hidden,
    /// A value, or nothing a namespace declares.
    Unknown,
}

/// A member as a block declares it.
type Declared<'a> = (Block, &'a TsScopeMember);

struct Index<'a> {
    facts: &'a [FileFacts],
    /// Each namespace's blocks, by path.
    blocks: HashMap<(Space<'a>, &'a str), Vec<Block>>,
    /// The names each namespace declares, by path and name.
    members: HashMap<(Space<'a>, &'a str, &'a str), Vec<Declared<'a>>>,
    /// Definitions of the files declaring a namespace, by qualified name,
    /// as `(file, definition)`: not those nested in another callable.
    defs: HashMap<(Space<'a>, &'a str), Vec<(usize, usize)>>,
    /// The names each file declares outside every namespace.
    top: HashMap<(usize, &'a str), Vec<&'a TsMemberKind>>,
    /// Each file's npm package.
    packages: Vec<&'a str>,
}

/// A file's calls being settled.
pub(crate) struct FileView<'a> {
    file: usize,
    bindings: Bindings<'a>,
}

/// What a file binds inside its functions and blocks
/// ([`FileFacts::ts_hiding`]), by name.
pub(crate) struct Bindings<'a> {
    hiding: HashMap<&'a str, Vec<Hides>>,
}

/// One binding that hides a name ([`cgg_core::TsHiding`]).
struct Hides {
    start: u32,
    end: u32,
    names_type: bool,
    /// The binding of the name around this one.
    outer: Option<usize>,
}

/// The npm package a file belongs to.
fn package_of(f: &FileFacts) -> &str {
    f.imports
        .iter()
        .find(|i| i.kind == "package-name")
        .map_or("", |i| i.alias.as_str())
}

pub(crate) fn plain_ident(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(|c: char| c.is_ascii_digit())
        && s.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_string()
    } else {
        format!("{path}.{name}")
    }
}

/// Whether an import of the file binds `name`.
pub(crate) fn imports_name(f: &FileFacts, name: &str) -> bool {
    f.imports.iter().any(|i| {
        matches!(i.kind.as_str(), "import" | "from-import")
            && i.alias.split(',').any(|item| {
                let item = item.trim();
                item.rsplit_once(" as ").map_or(item, |(_, l)| l.trim()) == name
            })
    })
}

/// A callable a namespace itself can hold, as opposed to a class's member.
fn is_function(d: &DefRecord) -> bool {
    matches!(
        d.variant,
        DefVariant::FreeFunction | DefVariant::AsyncFunction
    )
}

impl<'a> FileView<'a> {
    pub(crate) fn of(facts: &'a [FileFacts], file: usize) -> Self {
        FileView {
            file,
            bindings: Bindings::of(&facts[file]),
        }
    }

    /// [`Bindings::binding`].
    pub(crate) fn binding(
        &self,
        name: &str,
        site: u32,
    ) -> Result<Option<(u32, u32)>, ()> {
        self.bindings.binding(name, site)
    }

    /// [`Bindings::hidden`].
    pub(crate) fn hidden(&self, name: &str, site: u32, as_type: bool) -> bool {
        self.bindings.hidden(name, site, as_type)
    }
}

impl<'a> Bindings<'a> {
    pub(crate) fn of(facts: &'a FileFacts) -> Self {
        let mut hiding: HashMap<&'a str, Vec<Hides>> = HashMap::new();
        for h in &facts.ts_hiding {
            hiding.entry(h.name.as_str()).or_default().push(Hides {
                start: h.start_byte,
                end: h.end_byte,
                names_type: h.names_type,
                outer: None,
            });
        }
        for v in hiding.values_mut() {
            v.sort_by_key(|h| (h.start, std::cmp::Reverse(h.end)));
            let mut open: Vec<usize> = Vec::new();
            for i in 0..v.len() {
                while open.last().is_some_and(|&o| v[o].end <= v[i].start) {
                    open.pop();
                }
                v[i].outer = open.last().copied();
                open.push(i);
            }
        }
        Bindings { hiding }
    }

    /// The innermost binding of `name` around `at`, as an index among
    /// those of the name, and whether it is a value and no class; `None`
    /// when the name is the file's there.
    pub(crate) fn innermost(&self, name: &str, at: u32) -> Option<(usize, bool)> {
        let v = self.hiding.get(name)?;
        let mut i = v.partition_point(|h| h.start <= at).checked_sub(1);
        while let Some(k) = i {
            if at < v[k].end {
                return Some((k, !v[k].names_type));
            }
            i = v[k].outer;
        }
        None
    }

    /// The span of the one binding that hides `name` at `site`; `None` when
    /// none does. Two of one span (a parameter and a `var`) are not told
    /// apart: `Err`.
    pub(crate) fn binding(
        &self,
        name: &str,
        site: u32,
    ) -> Result<Option<(u32, u32)>, ()> {
        let Some(v) = self.hiding.get(name) else {
            return Ok(None);
        };
        let mut at = v.partition_point(|h| h.start <= site).checked_sub(1);
        while let Some(i) = at {
            if site < v[i].end {
                let span = |j: usize| v.get(j).map(|h| (h.start, h.end));
                let twin = i > 0 && span(i - 1) == span(i);
                return if twin { Err(()) } else { Ok(span(i)) };
            }
            at = v[i].outer;
        }
        Ok(None)
    }

    /// Whether a parameter, a local or a nested declaration hides `name` at
    /// `site` from the scopes of the file and its namespaces, none of which
    /// is inside a function. As a type, only one that names a type does.
    pub(crate) fn hidden(&self, name: &str, site: u32, as_type: bool) -> bool {
        let Some(v) = self.hiding.get(name) else {
            return false;
        };
        let mut at = v.partition_point(|h| h.start <= site).checked_sub(1);
        while let Some(i) = at {
            if site < v[i].end && (v[i].names_type || !as_type) {
                return true;
            }
            at = v[i].outer;
        }
        false
    }
}

/// The name a call is made through: the head of a dotted receiver
/// (`N.C`, `N!`, `N?.C`), or its bare name. A method of a call's result
/// (`make(x).f()`) is made through none.
fn head_of(r: &RefRecord) -> Option<&str> {
    let recv = r.receiver_hint.trim();
    let recv = recv.strip_prefix("new ").unwrap_or(recv);
    if recv.is_empty() {
        return (!r.dot_call).then_some(r.name.as_str());
    }
    let mut segs = recv
        .split('.')
        .map(|s| s.trim().trim_end_matches(['!', '?']));
    let head = segs.next()?;
    (plain_ident(head) && segs.all(plain_ident)).then_some(head)
}

impl<'a> Index<'a> {
    fn build(facts: &'a [FileFacts]) -> Option<Self> {
        let mut ix = Index {
            facts,
            blocks: HashMap::new(),
            members: HashMap::new(),
            defs: HashMap::new(),
            top: HashMap::new(),
            packages: facts.iter().map(package_of).collect(),
        };
        for (fi, f) in facts.iter().enumerate() {
            // The file's own scope alone declares no namespace.
            if f.ts_scopes.len() < 2 {
                continue;
            }
            let mut spaces: Vec<Space<'a>> = Vec::new();
            for (si, s) in f.ts_scopes.iter().enumerate() {
                let space = ix.space(fi, s);
                if s.path.is_empty() {
                    continue;
                }
                if !spaces.contains(&space) {
                    spaces.push(space);
                }
                let path = s.path.as_str();
                ix.blocks.entry((space, path)).or_default().push((fi, si));
                for m in &s.members {
                    ix.members
                        .entry((space, path, m.name.as_str()))
                        .or_default()
                        .push(((fi, si), m));
                }
            }
            let mut order: Vec<usize> = (0..f.definitions.len()).collect();
            order.sort_by_key(|&i| {
                let d = &f.definitions[i];
                (d.start_byte, std::cmp::Reverse(d.end_byte))
            });
            let mut open: Vec<(u32, u32)> = Vec::new();
            for i in order {
                let d = &f.definitions[i];
                while open.last().is_some_and(|&(_, e)| e <= d.start_byte) {
                    open.pop();
                }
                let span = (d.start_byte, d.end_byte);
                match open.iter().rev().find(|&&o| o != span) {
                    // Nested in another callable: reached from inside it.
                    Some(_) => {}
                    None => {
                        for &space in &spaces {
                            ix.defs
                                .entry((space, d.qualified_name.as_str()))
                                .or_default()
                                .push((fi, i));
                        }
                    }
                }
                open.push(span);
            }
        }
        if ix.blocks.is_empty() {
            return None;
        }
        for (fi, f) in facts.iter().enumerate() {
            for m in f.ts_scopes.first().into_iter().flat_map(|s| &s.members) {
                ix.top
                    .entry((fi, m.name.as_str()))
                    .or_default()
                    .push(&m.kind);
            }
        }
        Some(ix)
    }

    /// The functions, constructors and static methods namespaces hold, as
    /// `(file, start byte)`.
    fn members_held(&self) -> Vec<(usize, u32)> {
        self.defs
            .iter()
            .filter(|((space, qn), _)| {
                qn.match_indices('.')
                    .any(|(i, _)| self.blocks.contains_key(&(*space, &qn[..i])))
            })
            .flat_map(|(_, v)| v)
            .filter(|&&(fi, i)| {
                let d = &self.facts[fi].definitions[i];
                is_function(d)
                    || matches!(
                        d.variant,
                        DefVariant::Constructor | DefVariant::StaticMethod
                    )
            })
            .map(|&(fi, i)| (fi, self.facts[fi].definitions[i].start_byte))
            .collect()
    }

    fn space(&self, file: usize, s: &TsScope) -> Space<'a> {
        if s.global {
            Space::Global(self.packages[file])
        } else {
            Space::File(file)
        }
    }

    fn scope(&self, (f, s): Block) -> &'a TsScope {
        &self.facts[f].ts_scopes[s]
    }

    fn view(&self, file: usize) -> FileView<'a> {
        FileView::of(self.facts, file)
    }

    fn blocks_of<'s>(&'s self, space: Space<'a>, path: &'s str) -> &'s [Block] {
        self.blocks
            .get(&(space, path))
            .map_or(&[], |v| v.as_slice())
    }

    /// The path as the index holds it, when a namespace has it.
    fn known(&self, space: Space<'a>, path: &str) -> Option<&'a str> {
        let first = *self.blocks_of(space, path).first()?;
        Some(&self.scope(first).path)
    }

    /// How the blocks of namespace `path` declare `name`.
    fn declared<'s>(
        &'s self,
        space: Space<'a>,
        path: &'s str,
        name: &'s str,
    ) -> &'s [Declared<'a>] {
        self.members
            .get(&(space, path, name))
            .map_or(&[], |v| v.as_slice())
    }

    /// The kinds the file gives `name` outside every namespace.
    fn top_kinds<'s>(&'s self, file: usize, name: &'s str) -> &'s [&'a TsMemberKind] {
        self.top.get(&(file, name)).map_or(&[], |v| v.as_slice())
    }

    /// The kinds namespace `path` gives `name`, as code in the blocks
    /// `own` sees it; empty when it declares none they see.
    fn kinds(
        &self,
        space: Space<'a>,
        path: &str,
        name: &str,
        own: &[Block],
    ) -> Vec<&'a TsMemberKind> {
        self.declared(space, path, name)
            .iter()
            .filter(|(b, m)| m.exported || own.contains(b))
            .map(|(_, m)| &m.kind)
            .collect()
    }

    /// The scope around a site that declares `head`: its space and path
    /// (empty: the file's own or the global scope).
    fn declaring(
        &self,
        file: usize,
        own: &[Block],
        head: &str,
    ) -> Option<(Space<'a>, &'a str)> {
        for &b in own.iter().rev() {
            let s = self.scope(b);
            let space = self.space(b.0, s);
            if !self.kinds(space, &s.path, head, own).is_empty() {
                return Some((space, &s.path));
            }
        }
        let f = &self.facts[file];
        let top = f.ts_scopes.first()?;
        if !self.top_kinds(file, head).is_empty() {
            return Some((self.space(file, top), ""));
        }
        // A namespace another script file, or a `declare global`, holds.
        let global = Space::Global(self.packages[file]);
        (self.known(global, head).is_some() && !imports_name(f, head))
            .then_some((global, ""))
    }

    /// Follows `segs`, written where the blocks `own` are around, to the
    /// namespace or class it names.
    fn follow(&self, file: usize, own: &[Block], segs: &[&str], depth: u8) -> Path<'a> {
        let Some((mut space, at)) = segs
            .first()
            .and_then(|head| self.declaring(file, own, head))
        else {
            return Path::Unknown;
        };
        let mut path = at.to_string();
        for (i, seg) in segs.iter().enumerate() {
            let next = join(&path, seg);
            let kinds: Vec<&TsMemberKind> = if path.is_empty() {
                // The file's own declaration; another file's is a
                // namespace, or it would not have been found.
                self.top_kinds(file, seg).to_vec()
            } else {
                self.kinds(space, &path, seg, own)
            };
            if let Some(target) = alias_target(&kinds) {
                if depth >= MAX_ALIASES {
                    return Path::Unknown;
                }
                let target: Vec<&str> = target.split('.').collect();
                match self.follow_alias(file, space, &path, &target, depth) {
                    Path::At(s, p) => (space, path) = (s, p),
                    other => return other,
                }
                continue;
            }
            if self.known(space, &next).is_some()
                && (path.is_empty() || !kinds.is_empty())
            {
                path = next;
                continue;
            }
            // A class ends the path: its members are static ones.
            if i + 1 == segs.len()
                && kinds.iter().any(|k| matches!(k, TsMemberKind::Class))
            {
                return Path::At(space, next);
            }
            return if kinds.is_empty() && !self.declared(space, &path, seg).is_empty() {
                Path::Hidden
            } else {
                Path::Unknown
            };
        }
        Path::At(space, path)
    }

    /// Follows an alias's target from where the alias is declared: inside
    /// the namespace `path` (empty: at the top level of `file`).
    fn follow_alias(
        &self,
        file: usize,
        space: Space<'a>,
        path: &str,
        target: &[&str],
        depth: u8,
    ) -> Path<'a> {
        // The first block of each enclosing path and of its own.
        let around: Vec<Block> = path
            .match_indices('.')
            .map(|(i, _)| &path[..i])
            .chain(std::iter::once(path))
            .filter_map(|p| self.known(space, p))
            .filter_map(|p| self.blocks_of(space, p).first().copied())
            .collect();
        let from = around.last().map_or(file, |b| b.0);
        self.follow(from, &around, target, depth + 1)
    }

    /// The definitions named `qn` that `keep` takes, those of `file` alone
    /// when it holds one.
    fn defs_of(
        &self,
        file: usize,
        space: Space<'a>,
        qn: &str,
        keep: impl Fn(&DefRecord) -> bool,
    ) -> Vec<(cgg_core::FileId, u32)> {
        let mut found: Vec<(usize, u32)> = self
            .defs
            .get(&(space, qn))
            .into_iter()
            .flatten()
            .map(|&(fi, i)| (fi, &self.facts[fi].definitions[i]))
            .filter(|(_, d)| keep(d))
            .map(|(fi, d)| (fi, d.start_byte))
            .collect();
        if found.iter().any(|(fi, _)| *fi == file) {
            found.retain(|(fi, _)| *fi == file);
        }
        found
            .into_iter()
            .map(|(fi, b)| (self.facts[fi].file, b))
            .collect()
    }

    /// The namespace blocks around `site`, outermost first.
    fn blocks_at(&self, file: usize, site: u32) -> Vec<Block> {
        self.facts[file]
            .ts_scopes
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                !s.path.is_empty() && s.start_byte <= site && site < s.end_byte
            })
            .map(|(i, _)| (file, i))
            .collect()
    }

    fn settle_typed(&self, view: &FileView<'_>, r: &RefRecord) -> Option<NsCall> {
        let segs: Vec<&str> = r.receiver_hint.split('.').map(str::trim).collect();
        if r.value_ref || r.property_read || !segs.iter().all(|s| plain_ident(s)) {
            return None;
        }
        let own = self.blocks_at(view.file, r.site_byte);
        // A value of the name does not hide a type.
        if view.hidden(segs[0], r.site_byte, true) {
            return None;
        }
        let Path::At(space, path) = self.follow(view.file, &own, &segs, 0) else {
            return None;
        };
        // A class of the file itself is not this pass's.
        let (outer, class) = path.rsplit_once('.')?;
        if !self
            .declared(space, outer, class)
            .iter()
            .any(|(_, m)| matches!(m.kind, TsMemberKind::Class))
        {
            return None;
        }
        let qn = join(&path, &r.name);
        let defs = self.defs_of(view.file, space, &qn, |d| {
            matches!(
                d.variant,
                DefVariant::InherentMethod | DefVariant::TraitMethod
            )
        });
        (!defs.is_empty()).then_some(NsCall::new(qn, defs))
    }

    fn settle(&self, view: &FileView<'_>, r: &RefRecord) -> Option<NsCall> {
        if r.typed_receiver || r.dot_call || r.value_ref || r.property_read {
            return None;
        }
        let segs: Vec<&str> = match r.receiver_hint.as_str() {
            "" => Vec::new(),
            recv => recv.split('.').map(str::trim).collect(),
        };
        if !plain_ident(&r.name) || !segs.iter().all(|s| plain_ident(s)) {
            return None;
        }
        let file = view.file;
        let head = segs.first().copied().unwrap_or(r.name.as_str());
        let site = r.site_byte;
        let own = self.blocks_at(file, site);
        let (space, at) = self.declaring(file, &own, head)?;
        // A bare name the file or a module declares is not a namespace's.
        if segs.is_empty() && at.is_empty() {
            return None;
        }
        if segs.is_empty() {
            return self.member(file, space, at, &r.name, &own, 0);
        }
        match self.follow(file, &own, &segs, 0) {
            Path::At(space, path) => self.member(file, space, &path, &r.name, &own, 0),
            Path::Hidden => {
                Some(NsCall::new(join(&r.receiver_hint, &r.name), Vec::new()))
            }
            Path::Unknown => None,
        }
    }

    /// The call of `name` through `path`, a namespace or a class one holds.
    fn member(
        &self,
        file: usize,
        space: Space<'a>,
        path: &str,
        name: &str,
        own: &[Block],
        depth: u8,
    ) -> Option<NsCall> {
        let qn = join(path, name);
        let is_static = |d: &DefRecord| d.variant == DefVariant::StaticMethod;
        let Some(known) = self.known(space, path) else {
            // A static method of a class a namespace holds. A class of
            // the file itself is not this pass's.
            path.rsplit_once('.')?;
            let defs = self.defs_of(file, space, &qn, is_static);
            return (!defs.is_empty()).then_some(NsCall::new(qn, defs));
        };
        let kinds = self.kinds(space, path, name, own);
        // `export import f = Other.f;` then `A.f()`.
        if let Some(target) = alias_target(&kinds) {
            let (path_of, last) = target.rsplit_once('.')?;
            if depth >= MAX_ALIASES {
                return None;
            }
            let segs: Vec<&str> = path_of.split('.').collect();
            return match self.follow_alias(file, space, path, &segs, depth) {
                Path::At(s, p) => self.member(file, s, &p, last, &[], depth + 1),
                _ => None,
            };
        }
        // What an ambient declaration names is written elsewhere: the
        // ordinary reading may know where.
        let elsewhere = self
            .blocks_of(space, known)
            .iter()
            .any(|&b| self.scope(b).ambient);
        if kinds.is_empty() {
            // A static method of the class the namespace is merged with.
            let defs = self.defs_of(file, space, &qn, is_static);
            if defs.is_empty() && (elsewhere || self.merged_class(file, space, path)) {
                return None;
            }
            return Some(NsCall::new(qn, defs));
        }
        let defs = self.defs_of(file, space, &qn, is_function);
        if !defs.is_empty() {
            return Some(NsCall::new(qn, defs));
        }
        if kinds.iter().any(|k| matches!(k, TsMemberKind::Class)) {
            let qn = format!("{qn}.constructor");
            let defs =
                self.defs_of(file, space, &qn, |d| d.variant == DefVariant::Constructor);
            // A class writing no constructor: the ordinary reading says so.
            return (!defs.is_empty()).then_some(NsCall::new(qn, defs));
        }
        (!elsewhere).then_some(NsCall::new(qn, defs))
    }

    /// Whether a class shares the namespace's name: it may inherit static
    /// methods.
    fn merged_class(&self, file: usize, space: Space<'a>, path: &str) -> bool {
        let is_class = |k: &TsMemberKind| matches!(k, TsMemberKind::Class);
        match path.rsplit_once('.') {
            Some((outer, name)) => self
                .declared(space, outer, name)
                .iter()
                .any(|(_, m)| is_class(&m.kind)),
            None => self.top_kinds(file, path).iter().any(|k| is_class(k)),
        }
    }
}

/// The path an alias among `kinds` stands for.
fn alias_target<'k>(kinds: &[&'k TsMemberKind]) -> Option<&'k str> {
    kinds.iter().find_map(|k| match k {
        TsMemberKind::Alias(t) => Some(t.as_str()),
        _ => None,
    })
}

/// Settles the calls of every TypeScript file through the tree's
/// namespaces (see the module documentation), as written, and marks those
/// a parameter, a local or a nested declaration keeps from them
/// ([`FileFacts::ns_hidden`]), JavaScript's too.
pub fn settle(facts: &mut [FileFacts]) {
    let Some((settled, hidden, members, values)) = Index::build(facts).map(|ix| {
        let (mut settled, mut hidden) = (Vec::new(), Vec::new());
        let mut values = Vec::new();
        let names: HashSet<&str> = ix.blocks.keys().map(|(_, path)| *path).collect();
        for (fi, f) in facts.iter().enumerate() {
            let typescript = f.language == "typescript";
            if !typescript && f.language != "javascript" {
                continue;
            }
            let view = ix.view(fi);
            // `const toMarkdown = Parser.to`: the function it names.
            for r in f.js_value_reads.iter().filter(|_| typescript) {
                let call = cgg_core::RefRecord {
                    value_ref: false,
                    ..r.clone()
                };
                if !head_of(r).is_some_and(|h| view.hidden(h, r.site_byte, false))
                    && let Some(ns) = ix.settle(&view, &call)
                    && !ns.defs.is_empty()
                {
                    values.push((fi, r.clone(), ns));
                }
            }
            for (ri, r) in f.references.iter().enumerate() {
                let head = head_of(r);
                if let Some(head) = head.filter(|h| view.hidden(h, r.site_byte, false)) {
                    let hides = NsHidden {
                        receiver: r.receiver_hint.clone(),
                        names_namespace: names.contains(head),
                    };
                    hidden.push((fi, ri, hides));
                } else if typescript && let Some(call) = ix.settle(&view, r) {
                    settled.push((fi, ri, call));
                }
            }
        }
        (settled, hidden, ix.members_held(), values)
    }) else {
        return;
    };
    for (fi, ri, call) in settled {
        facts[fi].ns_calls.insert(ri, call);
    }
    for (fi, ri, hides) in hidden {
        facts[fi].ns_hidden.insert(ri, hides);
    }
    for (fi, r, ns) in values {
        let f = &mut facts[fi];
        f.ns_calls.insert(f.references.len(), ns);
        f.references.push(r);
    }
    for (fi, start) in members {
        facts[fi].ns_members.insert(start);
    }
}

/// Settles the method calls type propagation gave a class a namespace
/// holds (`s.run()`, `s: S`): `S` is the class in scope at the call, not
/// another namespace's of the name. Run after propagation.
pub fn settle_typed(facts: &mut [FileFacts]) {
    let Some(settled) = Index::build(facts).map(|ix| {
        let mut settled = Vec::new();
        for (fi, f) in facts.iter().enumerate() {
            if f.language != "typescript" {
                continue;
            }
            let view = ix.view(fi);
            for (ri, r) in f.references.iter().enumerate() {
                // A hidden name still spelled as written has no type.
                if !f.ns_calls.contains_key(&ri)
                    && f.ns_hidden
                        .get(&ri)
                        .is_none_or(|h| h.receiver != r.receiver_hint)
                    && let Some(call) = ix.settle_typed(&view, r)
                {
                    settled.push((fi, ri, call));
                }
            }
        }
        settled
    }) else {
        return;
    };
    for (fi, ri, call) in settled {
        facts[fi].ns_calls.insert(ri, call);
    }
}

/// How a namespace declares a name, over all its blocks.
#[derive(Debug, Default)]
struct Declaration {
    exported: bool,
    class: bool,
}

/// The namespaces a file writes, indexed for the module lookup.
#[derive(Debug)]
pub(crate) struct FileNamespaces<'a> {
    /// Path to whether a block of it is ambient.
    ambient: HashMap<&'a str, bool>,
    /// What each path declares, by path (empty: the file) and name.
    members: HashMap<(&'a str, &'a str), Declaration>,
}

impl<'a> FileNamespaces<'a> {
    /// `None` when the file writes no namespace.
    pub(crate) fn of(f: &'a FileFacts) -> Option<Self> {
        if f.ts_scopes.len() < 2 {
            return None;
        }
        let mut ambient: HashMap<&'a str, bool> = HashMap::new();
        let mut members: HashMap<(&'a str, &'a str), Declaration> = HashMap::new();
        for s in &f.ts_scopes {
            if !s.path.is_empty() {
                *ambient.entry(&s.path).or_default() |= s.ambient;
            }
            for m in &s.members {
                let d = members.entry((&s.path, &m.name)).or_default();
                d.exported |= m.exported;
                d.class |= matches!(m.kind, TsMemberKind::Class);
            }
        }
        Some(Self { ambient, members })
    }

    /// Whether code outside the file cannot name the callable `qn` through
    /// the namespaces: one on its path declares the next name without
    /// exporting it, or holds a function it does not declare (one an
    /// expression in it names). A method of a class merged with a namespace
    /// is no name of the namespace.
    pub(crate) fn hides(&self, qn: &str, function: bool) -> bool {
        qn.match_indices('.').any(|(i, _)| {
            let (path, rest) = (&qn[..i], &qn[i + 1..]);
            let name = rest.split('.').next().unwrap_or(rest);
            self.ambient.contains_key(path)
                && match self.members.get(&(path, name)) {
                    Some(d) => !d.exported,
                    None => function,
                }
        })
    }

    /// Whether the file writes the namespace `path` whole: a name it does
    /// not export is no member of it. Not an ambient one, whose members are
    /// written elsewhere, nor one merged with a class, which may inherit
    /// them.
    pub(crate) fn declares(&self, path: &str) -> bool {
        self.ambient.get(path) == Some(&false)
            && self
                .members
                .get(&path.rsplit_once('.').unwrap_or(("", path)))
                .is_none_or(|d| !d.class)
    }
}

/// Whether a bare call at `site` can name the definition starting at
/// `def`: the namespace block holding the definition holds the call too.
pub(crate) fn bare_call_reaches(f: &FileFacts, def: u32, site: u32) -> bool {
    f.ts_scopes
        .iter()
        .rev()
        .find(|s| !s.path.is_empty() && s.start_byte <= def && def < s.end_byte)
        .is_none_or(|s| s.start_byte <= site && site < s.end_byte)
}
