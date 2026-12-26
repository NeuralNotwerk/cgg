//! Nix calls whose callee the source settles.
//!
//! A Nix file is one expression, and its functions sit in attribute sets.
//! The plugin records what each name and attribute holds
//! ([`cgg_core::NixFacts`]), every name looked up in its scope; [`settle`]
//! follows a call's callee through them: `lib = import ./lib.nix { }` is
//! the set that file returns, `s // { f = …; }` has the members of both,
//! `inherit (lib) f;` is `lib`'s `f`, and `self` in `self: { f = …; }` is
//! read as the set itself, a guess.
//!
//! The answer goes on the reference ([`FileFacts::ns_calls`]): the
//! functions the call names, or none where a lookup by name would find one
//! the scope rules out. A call through a value cgg cannot see (a module's
//! `lib`) is left to the resolvers that follow.
//!
//! What loads a file by its path (`import ./m.nix`, `callPackage ./p.nix
//! { }`, `imports = [ ./m.nix ]`) is a call of that file's own callable.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use cgg_core::nix::{NixExpr, NixFacts, NixSite};
use cgg_core::{FileFacts, NIX_FILE_ATTR, NsCall, RefRecord};

use crate::cross_file::normalize_lexically;

/// How far a value is followed.
const MAX_DEPTH: usize = 200;

/// What an expression comes to: the expression that says so, by file (an
/// index) and place. `doubt`: something the tree does not show may take its
/// place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    file: usize,
    expr: u32,
    doubt: bool,
}

/// An attribute of a set.
enum Member {
    Is(Value),
    /// The set provably lacks it.
    Absent,
    Unknown,
}

/// The functions a value is.
#[derive(Default)]
struct Functions {
    defs: Vec<(usize, u32)>,
    doubt: bool,
    /// It may be something else as well.
    open: bool,
}

struct Tree<'a> {
    facts: &'a [FileFacts],
    /// The Nix files, by path.
    files: HashMap<PathBuf, usize>,
    /// The values worked out so far. `None` while one is being.
    known: HashMap<(usize, u32), Option<Value>>,
    depth: usize,
}

fn nix(f: &FileFacts) -> Option<&NixFacts> {
    f.nix.as_deref()
}

/// Settles the Nix calls whose callee the source gives, and adds the calls
/// of files.
pub fn settle(facts: &mut [FileFacts]) {
    if !facts.iter().any(|f| f.nix.is_some()) {
        return;
    }
    let (calls, added) = Tree::build(facts).answers();
    for (fi, ri, call) in calls {
        facts[fi].ns_calls.insert(ri, call);
    }
    for (fi, r, call) in added {
        let f = &mut facts[fi];
        f.ns_calls.insert(f.references.len(), call);
        f.references.push(r);
    }
    for f in facts {
        f.nix = None;
    }
}

type Answers = (Vec<(usize, usize, NsCall)>, Vec<(usize, RefRecord, NsCall)>);

impl<'a> Tree<'a> {
    fn build(facts: &'a [FileFacts]) -> Self {
        let files = facts
            .iter()
            .enumerate()
            .filter(|(_, f)| f.nix.is_some())
            .map(|(i, f)| (normalize_lexically(&f.path), i))
            .collect();
        Tree {
            facts,
            files,
            known: HashMap::new(),
            depth: 0,
        }
    }

    fn at(&self, file: usize, expr: u32) -> &'a NixExpr {
        nix(&self.facts[file])
            .and_then(|n| n.exprs.get(expr as usize))
            .unwrap_or(&NixExpr::Unknown)
    }

    fn unknown(file: usize) -> Value {
        Value {
            file,
            expr: 0,
            doubt: false,
        }
    }

    /// The file a path names from `file`: itself, or a directory's
    /// `default.nix`.
    fn file(&self, file: usize, path: &str) -> Option<usize> {
        let dir = self.facts[file].path.parent()?;
        let base = normalize_lexically(&dir.join(path));
        self.files
            .get(&base)
            .or_else(|| self.files.get(&base.join("default.nix")))
            .copied()
    }

    /// Follows an expression to the function, set, path or parameter it is.
    fn value(&mut self, file: usize, expr: u32) -> Value {
        match self.known.get(&(file, expr)) {
            Some(Some(v)) => return *v,
            // Its own value depends on it.
            Some(None) => return Self::unknown(file),
            None => {}
        }
        if self.depth >= MAX_DEPTH {
            return Self::unknown(file);
        }
        self.depth += 1;
        self.known.insert((file, expr), None);
        let v = self.follow(file, expr);
        self.known.insert((file, expr), Some(v));
        self.depth -= 1;
        v
    }

    fn follow(&mut self, file: usize, expr: u32) -> Value {
        let itself = Value {
            file,
            expr,
            doubt: false,
        };
        let doubted = |v: Value, doubt: bool| Value {
            doubt: v.doubt || doubt,
            ..v
        };
        match self.at(file, expr) {
            NixExpr::Alias(e) => self.value(file, *e),
            NixExpr::Select(on, name) => {
                let on = self.value(file, *on);
                match self.member(on, name) {
                    Member::Is(v) => v,
                    Member::Absent => Value {
                        expr: 1,
                        ..Self::unknown(file)
                    },
                    Member::Unknown => Self::unknown(file),
                }
            }
            NixExpr::OrElse(first, default) => {
                let v = self.value(file, *first);
                match self.at(v.file, v.expr) {
                    NixExpr::Other => self.value(file, *default),
                    NixExpr::Unknown => doubted(self.value(file, *default), true),
                    _ => v,
                }
            }
            NixExpr::Either(a, b) => {
                let (a, b) = (self.value(file, *a), self.value(file, *b));
                // Of a value and `null` or a string, the value.
                match (self.at(a.file, a.expr), self.at(b.file, b.expr)) {
                    (_, NixExpr::Other) => a,
                    (NixExpr::Other, _) => b,
                    _ => itself,
                }
            }
            NixExpr::Apply(f) => {
                let f = self.value(file, *f);
                match self.at(f.file, f.expr) {
                    NixExpr::Lambda { body, .. } => {
                        doubted(self.value(f.file, *body), f.doubt)
                    }
                    _ => Self::unknown(file),
                }
            }
            NixExpr::Import(path) => match self.imported(file, *path) {
                Some((to, doubt)) => {
                    let root = nix(&self.facts[to]).map_or(0, |n| n.root);
                    doubted(self.value(to, root), doubt)
                }
                None => Self::unknown(file),
            },
            NixExpr::With(sets, name) => {
                let mut doubt = false;
                for set in sets {
                    let set = self.value(file, *set);
                    match self.member(set, name) {
                        Member::Is(v) => return doubted(v, doubt),
                        Member::Absent => {}
                        Member::Unknown => doubt = true,
                    }
                }
                Self::unknown(file)
            }
            _ => itself,
        }
    }

    /// The file an expression names, and whether that is in doubt.
    fn imported(&mut self, file: usize, path: u32) -> Option<(usize, bool)> {
        let v = self.value(file, path);
        match self.at(v.file, v.expr) {
            NixExpr::Path(p) => Some((self.file(v.file, p)?, v.doubt)),
            _ => None,
        }
    }

    fn member(&mut self, on: Value, name: &str) -> Member {
        if self.depth >= MAX_DEPTH {
            return Member::Unknown;
        }
        self.depth += 1;
        let found = self.find_member(on, name);
        self.depth -= 1;
        match found {
            Member::Is(v) => Member::Is(Value {
                doubt: v.doubt || on.doubt,
                ..v
            }),
            m => m,
        }
    }

    fn find_member(&mut self, on: Value, name: &str) -> Member {
        let file = on.file;
        match self.at(file, on.expr) {
            NixExpr::Set { attrs, open } => {
                match attrs.binary_search_by(|(n, _)| n.as_str().cmp(name)) {
                    Ok(i) => Member::Is(self.value(file, attrs[i].1)),
                    Err(_) if *open => Member::Unknown,
                    Err(_) => Member::Absent,
                }
            }
            NixExpr::Update(a, b) => {
                let (a, b) = (self.value(file, *a), self.value(file, *b));
                let doubt = match self.member(b, name) {
                    Member::Is(v) => return Member::Is(v),
                    Member::Absent => false,
                    Member::Unknown => true,
                };
                match self.member(a, name) {
                    Member::Is(v) => Member::Is(Value {
                        doubt: v.doubt || doubt,
                        ..v
                    }),
                    Member::Absent if !doubt => Member::Absent,
                    _ => Member::Unknown,
                }
            }
            NixExpr::Either(a, b) => {
                let (a, b) = (self.value(file, *a), self.value(file, *b));
                match (self.member(a, name), self.member(b, name)) {
                    (Member::Is(a), Member::Is(b)) if a == b => Member::Is(a),
                    (Member::Is(v), _) | (_, Member::Is(v)) => {
                        Member::Is(Value { doubt: true, ..v })
                    }
                    (Member::Absent, Member::Absent) => Member::Absent,
                    _ => Member::Unknown,
                }
            }
            // `self: { … }`, `final: prev: { … }`: what takes such a
            // function hands it its own result (`lib.fix`, an overlay).
            NixExpr::Param(lambda) => match self.own_result(file, *lambda) {
                Some(set) => match self.member(set, name) {
                    Member::Is(v) => Member::Is(Value { doubt: true, ..v }),
                    _ => Member::Unknown,
                },
                None => Member::Unknown,
            },
            _ => Member::Unknown,
        }
    }

    /// The set a lambda returns, for a parameter that may be it: not the
    /// `prev` of an overlay, which is the set before it.
    fn own_result(&mut self, file: usize, lambda: u32) -> Option<Value> {
        let NixExpr::Lambda {
            body,
            curried: false,
            ..
        } = self.at(file, lambda)
        else {
            return None;
        };
        let mut v = self.value(file, *body);
        while let NixExpr::Lambda { body, .. } = self.at(v.file, v.expr) {
            if v.file != file {
                return None;
            }
            v = self.value(v.file, *body);
        }
        matches!(
            self.at(v.file, v.expr),
            NixExpr::Set { .. } | NixExpr::Update(..)
        )
        .then_some(v)
    }

    fn functions(&mut self, v: Value, out: &mut Functions) {
        out.doubt |= v.doubt;
        match self.at(v.file, v.expr) {
            NixExpr::Lambda { def: Some(at), .. } => {
                if !out.defs.contains(&(v.file, *at)) {
                    out.defs.push((v.file, *at));
                }
            }
            NixExpr::Either(a, b) if self.depth < MAX_DEPTH => {
                self.depth += 1;
                for e in [*a, *b] {
                    let e = self.value(v.file, e);
                    self.functions(e, out);
                }
                self.depth -= 1;
            }
            // A set with `__functor` is called as that function.
            NixExpr::Set { .. } | NixExpr::Update(..) => {
                match self.member(v, "__functor") {
                    Member::Is(f)
                        if matches!(
                            self.at(f.file, f.expr),
                            NixExpr::Lambda { .. }
                        ) =>
                    {
                        self.functions(f, out);
                    }
                    _ => out.open = true,
                }
            }
            _ => out.open = true,
        }
    }

    /// What the receiver of a call starts from.
    fn head(&self, file: usize, mut expr: u32) -> &'a NixExpr {
        for _ in 0..MAX_DEPTH {
            expr = match self.at(file, expr) {
                NixExpr::Alias(e)
                | NixExpr::Select(e, _)
                | NixExpr::OrElse(e, _)
                | NixExpr::Apply(e) => *e,
                e => return e,
            };
        }
        &NixExpr::Unknown
    }

    fn answers(mut self) -> Answers {
        let facts = self.facts;
        // The names a lookup by name could find.
        let names: HashSet<&str> = facts
            .iter()
            .filter(|f| f.nix.is_some())
            .flat_map(|f| f.definitions.iter().map(|d| d.simple_name.as_str()))
            .collect();
        let (mut calls, mut added) = (Vec::new(), Vec::new());
        for (fi, f) in facts.iter().enumerate() {
            let Some(n) = nix(f) else {
                continue;
            };
            let own = Own::of(f);
            for (ri, r) in f.references.iter().enumerate() {
                let Ok(i) = n.calls.binary_search_by_key(&r.site_byte, |c| c.0) else {
                    continue;
                };
                if let Some(call) = self.call(fi, n.calls[i].1, r, &own, &names) {
                    calls.push((fi, ri, call));
                }
            }
            for site in &n.loads {
                if let Some((to, doubt)) = self.imported(fi, site.expr)
                    && let Some(d) = own_callable(&facts[to])
                {
                    let call = NsCall {
                        qn: d.0.to_string(),
                        defs: vec![(facts[to].file, d.1)],
                        doubtful: doubt,
                    };
                    added.push((fi, reference(site, d.0, false), call));
                }
            }
            for site in &n.reads {
                let mut found = Functions::default();
                let v = self.value(fi, site.expr);
                self.functions(v, &mut found);
                if !found.defs.is_empty() {
                    let call = self.ns_call(&site.name, &found);
                    added.push((fi, reference(site, &site.name, true), call));
                }
            }
        }
        (calls, added)
    }

    fn ns_call(&self, name: &str, found: &Functions) -> NsCall {
        NsCall {
            qn: name.to_string(),
            defs: found
                .defs
                .iter()
                .map(|(f, at)| (self.facts[*f].file, *at))
                .collect(),
            doubtful: found.doubt || found.open,
        }
    }

    fn call(
        &mut self,
        fi: usize,
        callee: u32,
        r: &RefRecord,
        own: &Own<'_>,
        names: &HashSet<&str>,
    ) -> Option<NsCall> {
        let written = match r.receiver_hint.as_str() {
            "" => r.name.clone(),
            on => format!("{on}.{}", r.name),
        };
        let v = self.value(fi, callee);
        let mut found = Functions::default();
        self.functions(v, &mut found);
        if !found.defs.is_empty() {
            return Some(self.ns_call(&written, &found));
        }
        if !names.contains(r.name.as_str()) {
            return None;
        }
        let nothing = || Some(NsCall::new(written.clone(), Vec::new()));
        // A set without the name, or a function cgg has no callable for.
        if !matches!(
            self.at(v.file, v.expr),
            NixExpr::Unknown | NixExpr::Param(_) | NixExpr::Formal(_)
        ) {
            return nothing();
        }
        if r.receiver_hint.is_empty() {
            // Nothing in scope has the name: the attribute of the file a
            // lookup by name finds is not in scope either.
            return match self.head(fi, callee) {
                NixExpr::With(..) => own.simple.contains(r.name.as_str()).then(nothing)?,
                _ => None,
            };
        }
        // `prev.f`, `args.f`: a parameter of a function in the file is not
        // the set of that name the file also has, nor the overlay's own.
        // One of the file's own parameter may be (`config.lib.f`).
        let of_file = |t: &Self, lambda: &u32| {
            matches!(t.at(fi, *lambda), NixExpr::Lambda { def: Some(at), curried, .. }
                if own.file == Some(*at) && !curried)
        };
        let same = own.qualified.get(written.as_str()).copied();
        match self.head(fi, callee) {
            NixExpr::Builtin if r.receiver_hint.starts_with("builtins") => nothing(),
            NixExpr::Param(l) if matches!(self.at(fi, *l), NixExpr::Lambda { curried: true, .. }) => {
                own.simple.contains(r.name.as_str()).then(nothing)?
            }
            NixExpr::Param(l) | NixExpr::Formal(l) if !of_file(self, l) => {
                own.simple.contains(r.name.as_str()).then(nothing)?
            }
            _ => same.map(|at| NsCall {
                qn: written.clone(),
                defs: vec![(self.facts[fi].file, at)],
                doubtful: true,
            }),
        }
    }
}

/// The functions of one file, by name.
struct Own<'a> {
    simple: HashSet<&'a str>,
    /// By attribute path, where one function has it.
    qualified: HashMap<&'a str, u32>,
    /// The file's own callable.
    file: Option<u32>,
}

impl<'a> Own<'a> {
    fn of(f: &'a FileFacts) -> Self {
        let mut qualified: HashMap<&str, Option<u32>> = HashMap::new();
        for d in &f.definitions {
            qualified
                .entry(&d.qualified_name)
                .and_modify(|at| *at = None)
                .or_insert(Some(d.start_byte));
        }
        Own {
            simple: f
                .definitions
                .iter()
                .map(|d| d.simple_name.as_str())
                .collect(),
            qualified: qualified
                .into_iter()
                .filter_map(|(n, at)| Some((n, at?)))
                .collect(),
            file: own_callable(f).map(|d| d.1),
        }
    }
}

/// The name and start byte of the callable a file is.
fn own_callable(f: &FileFacts) -> Option<(&str, u32)> {
    f.definitions
        .iter()
        .find(|d| d.attributes.iter().any(|a| a == NIX_FILE_ATTR))
        .map(|d| (d.qualified_name.as_str(), d.start_byte))
}

fn reference(site: &NixSite, name: &str, value_ref: bool) -> RefRecord {
    RefRecord {
        name: name.to_string(),
        site_line: site.site_line,
        site_byte: site.site_byte,
        value_ref,
        ..Default::default()
    }
}
