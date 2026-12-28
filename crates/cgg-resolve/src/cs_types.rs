//! C#: which declared type a name written in a file means.
//!
//! The owner index keys types by bare name and the plugin's qualified
//! names leave out a file-scoped namespace, so neither can tell `A.U` from
//! `B.U`. This index keys a type by its whole path (`A.Outer.Inner`) and
//! reads a written name the way the language does, innermost scope first:
//!
//! 1. the calling type, the types around it, and the member types each
//!    inherits;
//! 2. for each `namespace` around the site, its own types and then the
//!    aliases and `using`s of that declaration's body, and so on outwards
//!    through the namespaces its name nests in;
//! 3. the global namespace, then the file's own aliases and `using`s and
//!    its project's, the SDK's included.
//!
//! The first scope that declares the name decides; an outer scope with
//! another type of the name keeps the choice from being certain: a tree
//! may hold a namespace the calling project does not reference, and `T`
//! and `T<U>`, two types, share a name here.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use cgg_core::{FileFacts, FileId, ImportRecord};

#[derive(Default)]
struct Type {
    /// The files that declare it, each with its directory: several for a
    /// `partial` type, and for copies of one (a sample's per project).
    sites: Vec<(FileId, PathBuf)>,
    /// The bases that resolve to types of the tree, by path.
    bases: Vec<String>,
    /// A written base names some type of the tree but none in scope.
    open: bool,
    /// A declaration has type parameters: `T<U>` is not `T`.
    generic: bool,
}

/// What a written type name means at a site.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Named {
    /// This type; `others` are the ones further scopes have of the name.
    One { path: String, others: Vec<String> },
    /// Two `using`s of one scope declare it.
    Several(Vec<String>),
    /// No type of the tree in scope.
    Unknown,
}

#[derive(Default)]
pub(crate) struct CsTypes<'a> {
    types: HashMap<String, Type>,
    /// Bare names some type of the tree has.
    stems: HashSet<String>,
    /// The namespaces the tree declares, and those around them.
    spaces: HashSet<String>,
    files: HashMap<FileId, &'a FileFacts>,
}

/// The namespace a file-scoped `namespace N;` puts the file in, which its
/// qualified names leave out; empty for block namespaces and none.
pub(crate) fn file_scoped_namespace(f: &FileFacts) -> &str {
    if f.inline_modules.is_empty() {
        f.packages.first().map_or("", String::as_str)
    } else {
        ""
    }
}

/// The namespace declared around byte `site`.
pub(crate) fn namespace_at(f: &FileFacts, site: u32) -> &str {
    f.inline_modules
        .iter()
        .filter(|m| m.start_byte <= site && site < m.end_byte)
        .max_by_key(|m| m.start_byte)
        .map_or_else(|| file_scoped_namespace(f), |m| m.path.as_str())
}

/// The path `p` below the namespace `ns`, when it is written in full.
pub(crate) fn below_namespace<'q>(ns: &str, p: &'q str) -> &'q str {
    if ns.is_empty() {
        return p;
    }
    p.strip_prefix(ns)
        .and_then(|r| r.strip_prefix('.'))
        .unwrap_or(p)
}

/// The whole path of the type a file spells `owner` in its qualified
/// names. A constructor the compiler generates (`record R(int X);`) is
/// recorded with its namespace even in a file-scoped one.
pub(crate) fn type_path(f: &FileFacts, owner: &str) -> String {
    let ns = file_scoped_namespace(f);
    join(ns, below_namespace(ns, owner))
}

/// A byte of `f` in the namespace the type `path` is declared in, below its
/// `using`s.
fn header_site(f: &FileFacts, path: &str) -> u32 {
    f.inline_modules
        .iter()
        .filter(|m| {
            path.strip_prefix(m.path.as_str())
                .is_some_and(|r| r.starts_with('.'))
        })
        .max_by_key(|m| m.path.len())
        .map_or(u32::MAX, |m| m.end_byte - 1)
}

fn join(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_string()
    } else {
        format!("{scope}.{name}")
    }
}

/// `p`, then each path it nests in (`a.b.c`, `a.b`, `a`).
fn outward(p: &str) -> impl Iterator<Item = &str> {
    std::iter::successors((!p.is_empty()).then_some(p), |p| {
        p.rsplit_once('.').map(|(o, _)| o)
    })
}

/// A written type as a dotted path: no `global::`, type arguments or `?`.
/// `None` when it is not one (`Make()`, `xs[0]`).
fn dotted_name(written: &str) -> Option<String> {
    let w = written.trim().trim_start_matches("global::");
    let mut out = String::with_capacity(w.len());
    let mut depth = 0u32;
    for c in w.chars() {
        match c {
            '<' => depth += 1,
            '>' => depth = depth.checked_sub(1)?,
            _ if depth > 0 || c.is_whitespace() => {}
            '?' => {}
            '.' | '_' | '@' => out.push(c),
            c if c.is_alphanumeric() => out.push(c),
            _ => return None,
        }
    }
    (depth == 0 && !out.is_empty() && out.split('.').all(|s| !s.is_empty()))
        .then_some(out)
}

impl<'a> CsTypes<'a> {
    pub(crate) fn build(facts: &'a [FileFacts]) -> Self {
        let mut out = Self::default();
        let mut raw: Vec<(String, &FileFacts, &[String])> = Vec::new();
        for f in facts.iter().filter(|f| f.language == "csharp") {
            out.files.insert(f.file, f);
            let ns = file_scoped_namespace(f);
            for p in f.packages.iter().map(String::as_str).chain([ns]) {
                out.spaces.extend(outward(p).map(str::to_string));
            }
            let dir = f.path.parent().map(PathBuf::from).unwrap_or_default();
            let generic: HashSet<&str> =
                f.generic_types.iter().map(String::as_str).collect();
            for c in &f.classes {
                let path = join(ns, &c.class_qn);
                out.stems
                    .insert(path.rsplit('.').next().unwrap_or(&path).to_string());
                let sites = &mut out.types.entry(path.clone()).or_default().sites;
                if sites.last().is_none_or(|(at, _)| *at != f.file) {
                    sites.push((f.file, dir.clone()));
                }
                if generic.contains(c.class_qn.as_str()) {
                    out.types.entry(path.clone()).or_default().generic = true;
                }
                if !c.base_types.is_empty() {
                    raw.push((path, f, &c.base_types));
                }
            }
        }
        // Bases are read without the member types a base may itself
        // inherit: those are what is being built.
        let mut bases: Vec<(String, Vec<String>, bool)> = Vec::with_capacity(raw.len());
        for (path, f, written) in raw {
            let site = header_site(f, &path);
            let around = path.rsplit_once('.').map_or("", |(o, _)| o);
            let (mut to, mut open) = (Vec::new(), false);
            for b in written {
                match out.named_from(f, site, around, b) {
                    Named::One { path: p, .. } if p != path => to.push(p),
                    Named::One { .. } => {}
                    Named::Several(_) => open = true,
                    Named::Unknown => {
                        // A nested class may name a member type the class
                        // around it inherits.
                        let nested = around.len() > namespace_at(f, site).len();
                        open |=
                            out.may_name(b) && (nested || !out.opens_outside(f, site, b));
                    }
                }
            }
            bases.push((path, to, open));
        }
        for (path, to, open) in bases {
            if let Some(t) = out.types.get_mut(&path) {
                for b in to {
                    if !t.bases.contains(&b) {
                        t.bases.push(b);
                    }
                }
                t.open |= open;
            }
        }
        out
    }

    /// The whole path of the type a member with qualified name `qn`
    /// belongs to.
    pub(crate) fn owner_path(&self, file: FileId, qn: &str) -> Option<String> {
        let f = self.files.get(&file)?;
        let (owner, _) = crate::names::split_last_segment(qn)?;
        Some(type_path(f, owner))
    }

    /// The type `written` means at byte `site` of `file`, inside the
    /// callable `caller_qn`.
    pub(crate) fn named(
        &self,
        file: FileId,
        site: u32,
        caller_qn: Option<&str>,
        written: &str,
    ) -> Named {
        let Some(f) = self.files.get(&file) else {
            return Named::Unknown;
        };
        let around = caller_qn
            .and_then(|q| self.owner_path(file, q))
            .unwrap_or_default();
        // A member outside every type, below a namespace block, is one the
        // parser lost the end of (statements of a program come first): it
        // is in the last block that opened before it.
        let site = if around.is_empty() && namespace_at(f, site).is_empty() {
            f.inline_modules
                .iter()
                .rfind(|m| m.start_byte <= site)
                .map_or(site, |m| m.end_byte - 1)
        } else {
            site
        };
        self.named_from(f, site, &around, written)
    }

    /// The type `written` means in the type `around` as `file` declares it.
    pub(crate) fn named_in(&self, file: FileId, around: &str, written: &str) -> Named {
        match self.files.get(&file) {
            Some(f) => self.named_from(f, header_site(f, around), around, written),
            None => Named::Unknown,
        }
    }

    /// Whether `written`, which no type in scope is, is none of the tree's.
    pub(crate) fn outside(&self, file: FileId, written: &str) -> bool {
        let head = written.split('.').next().unwrap_or(written);
        !self.may_name(written)
            && self.files.get(&file).is_some_and(|f| {
                f.imports
                    .iter()
                    .all(|i| i.alias != head || i.alias.is_empty())
            })
    }

    /// The path of the type a field's declarations write as `written`, each
    /// in the class of a file: what
    /// [`cgg_core::RefRecord::receiver_module`] carries for a receiver typed
    /// by another file, `?` after it where the choice is not certain.
    /// `None` when it is no one type of the tree.
    pub(crate) fn written_type(
        &self,
        from: &[(FileId, &str)],
        written: &str,
    ) -> Option<String> {
        if !self.may_name(written) {
            return None;
        }
        let mut found: Option<String> = None;
        for (file, owner) in from {
            let f = self.files.get(file)?;
            let around = type_path(f, owner);
            let Named::One { mut path, others } =
                self.named_from(f, header_site(f, &around), &around, written)
            else {
                return None;
            };
            if !others.is_empty() {
                path.push('?');
            }
            if found.as_ref().is_some_and(|p| *p != path) {
                return None;
            }
            found = Some(path);
        }
        found
    }

    /// The type a [`Self::written_type`] path stands for.
    pub(crate) fn at_path(&self, path: &str) -> Named {
        let (path, others) = match path.strip_suffix('?') {
            Some(p) => (p, vec![String::new()]),
            None => (path, Vec::new()),
        };
        match self.types.contains_key(path) {
            true => Named::One {
                path: path.to_string(),
                others,
            },
            false => Named::Unknown,
        }
    }

    /// Whether some type of the tree has the last name of `written`.
    fn may_name(&self, written: &str) -> bool {
        dotted_name(written)
            .is_some_and(|w| self.stems.contains(w.rsplit('.').next().unwrap_or(&w)))
    }

    /// Whether `written`, a name no scope around byte `site` of `f`
    /// declares, can be a type of a namespace opened there and not
    /// declared in the tree.
    fn opens_outside(&self, f: &FileFacts, site: u32, written: &str) -> bool {
        let ns = namespace_at(f, site);
        dotted_name(written).is_some_and(|w| !w.contains('.'))
            && f.imports.iter().any(|i| {
                i.kind == "using"
                    && i.alias.is_empty()
                    && i.scope.is_none_or(|(b, e)| b <= site && site < e)
                    && !outward(if i.is_ambient() { "" } else { ns })
                        .chain(std::iter::once(""))
                        .any(|s| self.spaces.contains(&join(s, &i.path)))
            })
    }

    fn named_from(&self, f: &FileFacts, site: u32, around: &str, written: &str) -> Named {
        let absolute = written.trim().starts_with("global::");
        let Some(w) = dotted_name(written) else {
            return Named::Unknown;
        };
        if !self.stems.contains(w.rsplit('.').next().unwrap_or(&w))
            && !f.imports.iter().any(|i| i.alias == w)
        {
            return Named::Unknown;
        }
        if absolute {
            return match self.types.contains_key(&w) {
                true => Named::One {
                    path: w,
                    others: Vec::new(),
                },
                false => Named::Unknown,
            };
        }
        // The scopes' answers, innermost first.
        let mut found: Vec<String> = Vec::new();
        // One scope's answer; `Some` ends the walk.
        let mut see = |mut hits: Vec<String>| -> Option<Named> {
            hits.sort_unstable();
            hits.dedup();
            if found.is_empty() && hits.len() > 1 {
                return Some(Named::Several(hits));
            }
            for h in hits {
                if !found.contains(&h) {
                    found.push(h);
                }
            }
            None
        };
        let ns = namespace_at(f, site);
        for scope in outward(around).filter(|p| p.len() > ns.len()) {
            // A member type hides the rest: nothing further out is asked.
            if let Some(path) = self.member(scope, &w) {
                return Named::One {
                    path,
                    others: Vec::new(),
                };
            }
        }
        // The namespace declarations around the site, innermost first; a
        // file-scoped one is the file.
        let mut decls: Vec<(&str, u32)> = f
            .inline_modules
            .iter()
            .filter(|m| m.start_byte <= site && site < m.end_byte)
            .map(|m| (m.path.as_str(), m.end_byte))
            .collect();
        decls.sort_by_key(|(p, end)| (*end, std::cmp::Reverse(p.len())));
        if decls.is_empty() && !ns.is_empty() {
            decls.push((ns, 0));
        }
        let mut in_body: Option<String> = None;
        for (i, (path, end)) in decls.iter().enumerate() {
            let outer = decls.get(i + 1).map_or("", |(p, _)| p);
            for scope in outward(path).take_while(|p| p.len() > outer.len()) {
                if let Some(n) = see(self.declared(join(scope, &w))) {
                    return n;
                }
                if scope == *path && *end != 0 {
                    let own = f
                        .imports
                        .iter()
                        .filter(|i| i.scope.is_some_and(|(_, e)| e == *end));
                    let opened = self.imported(own, path, &w);
                    // Written there, a `using` is meant.
                    if in_body.is_none() {
                        in_body = opened.first().cloned();
                    }
                    if let Some(n) = see(opened) {
                        return n;
                    }
                }
            }
        }
        // A type of the global namespace hides a `using`'s, but one of
        // another directory is as a rule another program's.
        let global = self.declared(w.clone());
        let here = f.path.parent();
        let (near, far): (Vec<String>, Vec<String>) = global.into_iter().partition(|p| {
            self.types
                .get(p)
                .is_some_and(|t| t.sites.iter().any(|(_, d)| Some(d.as_path()) == here))
        });
        if let Some(n) = see(near) {
            return n;
        }
        let own = f.imports.iter().filter(|i| i.scope.is_none());
        // `using X;` after `namespace N;` may be written relative to `N`.
        let mut opened = self.imported(own, file_scoped_namespace(f), &w);
        opened.extend(
            f.implicit_usings
                .iter()
                .map(|ns| join(ns, &w))
                .filter(|p| self.types.contains_key(p)),
        );
        if let Some(n) = see(opened).or_else(|| see(far)) {
            return n;
        }
        // Between a type this file, or one beside it, declares and one of
        // an inner scope declared elsewhere, the near one: programs of one
        // tree share namespaces they do not share types of.
        let in_file = |p: &String| {
            self.types
                .get(p)
                .is_some_and(|t| t.sites.iter().any(|(at, _)| *at == f.file))
        };
        let near = |p: &String| {
            self.types
                .get(p)
                .is_some_and(|t| t.sites.iter().any(|(_, d)| Some(d.as_path()) == here))
        };
        let pick = match found.first() {
            Some(first)
                if found.len() > 1 && in_body.as_ref() != Some(first) && !near(first) =>
            {
                let at = found.iter().position(in_file);
                at.or_else(|| found.iter().position(near)).unwrap_or(0)
            }
            Some(_) => 0,
            None => return Named::Unknown,
        };
        let path = found.remove(pick);
        // A type of the site's own namespace declared beside the file is of
        // the same program, and hides every `using`'s of its name: only one
        // with other type parameters could be meant instead.
        let generic = |p: &String| self.types.get(p).is_some_and(|t| t.generic);
        if !ns.is_empty()
            && path.rsplit_once('.').is_some_and(|(o, _)| o == ns)
            && near(&path)
            && !std::iter::once(&path).chain(&found).any(generic)
        {
            found.clear();
        }
        Named::One {
            path,
            others: found,
        }
    }

    fn declared(&self, path: String) -> Vec<String> {
        self.nested(&path).into_iter().collect()
    }

    /// `path` as a declared type, its last names read through what the
    /// types before them inherit (`Derived.Inner` declared by the base).
    fn nested(&self, path: &str) -> Option<String> {
        if self.types.contains_key(path) {
            return Some(path.to_string());
        }
        let (owner, last) = path.rsplit_once('.')?;
        if !self.types.contains_key(owner) {
            return None;
        }
        self.member(owner, last)
    }

    /// The member type `name` of `ty` or of the nearest type it inherits.
    fn member(&self, ty: &str, name: &str) -> Option<String> {
        let own = join(ty, name);
        if self.types.contains_key(&own) {
            return Some(own);
        }
        self.ancestors(ty)
            .into_iter()
            .map(|a| join(a, name))
            .find(|p| self.types.contains_key(p))
    }

    /// The types of the tree `ty` inherits from, nearest first.
    pub(crate) fn ancestors(&self, ty: &str) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        let mut at = 0;
        let mut next = self.types.get(ty);
        while let Some(t) = next {
            for b in &t.bases {
                if b != ty && !out.contains(&b.as_str()) {
                    out.push(b);
                }
            }
            next = out.get(at).and_then(|b| self.types.get(*b));
            at += 1;
        }
        out
    }

    /// Whether some base of `ty`, or of a type it inherits from, may be a
    /// type of the tree that could not be told.
    pub(crate) fn bases_open(&self, ty: &str) -> bool {
        std::iter::once(ty)
            .chain(self.ancestors(ty))
            .any(|t| self.types.get(t).is_some_and(|t| t.open))
    }

    /// Whether every part of `ty` is declared in one directory.
    pub(crate) fn one_site(&self, ty: &str) -> bool {
        self.types
            .get(ty)
            .is_some_and(|t| t.sites.windows(2).all(|w| w[0].1 == w[1].1))
    }

    /// The types `w` names through these `using`s, written in `ns`.
    fn imported<'i>(
        &self,
        usings: impl Iterator<Item = &'i ImportRecord>,
        ns: &str,
        w: &str,
    ) -> Vec<String> {
        let (head, rest) = w.split_once('.').unwrap_or((w, ""));
        let (mut aliased, mut opened) = (Vec::new(), Vec::new());
        for i in usings {
            // A `using` in a namespace is read against that namespace and
            // those around it first (`using Pipeline;` in `App.Tests` can
            // mean `App.Pipeline`).
            let relative = |tail: &str| {
                outward(if i.is_ambient() { "" } else { ns })
                    .chain(std::iter::once(""))
                    .find_map(|scope| self.nested(&join(&join(scope, &i.path), tail)))
            };
            match i.kind.as_str() {
                "using" if i.alias == head => {
                    let Some(path) = dotted_name(&i.path) else {
                        continue;
                    };
                    aliased.extend(
                        outward(if i.is_ambient() { "" } else { ns })
                            .chain(std::iter::once(""))
                            .find_map(|scope| {
                                let p = join(scope, &path);
                                self.nested(&if rest.is_empty() {
                                    p
                                } else {
                                    join(&p, rest)
                                })
                            }),
                    );
                }
                // A `using` opens a namespace's types, not the namespaces
                // below it: `B.U` through `using A;` needs a type `A.B`.
                "using" if i.alias.is_empty() => {
                    if rest.is_empty() || relative(head).is_some() {
                        opened.extend(relative(w));
                    }
                }
                "using-static" => opened.extend(relative(w)),
                _ => {}
            }
        }
        if aliased.is_empty() { opened } else { aliased }
    }
}
