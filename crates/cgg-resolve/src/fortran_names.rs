//! Fortran calls whose callee the scoping rules settle.
//!
//! The plugin records what every scoping unit declares
//! ([`cgg_core::FortranFacts`]); [`settle`] looks each called name up as a
//! compiler does: in the procedure, in the modules it uses (through what
//! those use and do not hide), then in the unit around it, and last among
//! the external procedures of the tree. Names arrive folded to lower case
//! ([`crate::case_fold`]).
//!
//! - `f(x)` where the name is an array, wherever it is declared, is an
//!   element of it and no call.
//! - A generic name (`interface g`, `generic ::`, an operator) reaches the
//!   procedures it lists whose arguments can take the call's: `high` when
//!   that leaves one.
//! - `x%m(…)` is looked up in the declared type of `x` and what it extends.
//!   A deferred binding reaches the procedures the extending types bind.
//! - A procedure an `interface` block declares is the one of its name
//!   written in the tree, if there is one.
//! - A module or an external procedure that several files hold is the
//!   nearest one, at `medium`.
//!
//! The answer goes on the reference ([`FileFacts::ns_calls`]). A call the
//! rules lead nowhere, where all the modules in scope are known, gets none;
//! where one is not in the tree the later resolvers still guess by name.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use cgg_core::fortran::{FortranResult, intrinsic_result};
use cgg_core::ids::FileId;
use cgg_core::{
    FileFacts, FortranArg, FortranEntity, FortranFacts, FortranIndex, FortranScope,
    FortranScopeKind, FortranSeg, FortranSite, FortranSiteKind, FortranType,
    FortranTypeRef, FortranValue, FortranVar, LocalBinding, NsCall, RefRecord,
    VALUE_REF_HINT,
};
use rayon::prelude::*;

/// How many modules, types or names one question goes through.
const MAX_DEPTH: usize = 32;

/// A scope: the file (by index) and the scope's index in it.
type At = (usize, u32);

/// A name's meaning, and the scope that declares it.
type Entity<'a> = (At, &'a FortranEntity);

/// What looking a name up gave.
#[derive(Clone, Debug, Default)]
struct Found<'a> {
    of: Vec<Entity<'a>>,
    /// Which copy of a module holds it is a guess.
    doubt: bool,
    /// A module that is not in the tree, or an included file, may declare
    /// the name.
    open: bool,
    /// The module outside the tree an `only` list takes the name from.
    outside: Option<String>,
    /// The compiler or a module that is not in the tree may add procedures
    /// to the generic name.
    extended: bool,
}

impl<'a> Found<'a> {
    fn add(&mut self, other: Found<'a>) {
        for e in other.of {
            if !self
                .of
                .iter()
                .any(|(at, x)| *at == e.0 && std::ptr::eq(*x, e.1))
            {
                self.of.push(e);
            }
        }
        self.doubt |= other.doubt;
        self.open |= other.open;
        self.outside = self.outside.take().or(other.outside);
        self.extended |= other.extended;
    }
}

/// The procedures a name or a binding leads to.
#[derive(Clone, Debug, Default)]
struct Callees {
    /// Each by its scope.
    of: Vec<At>,
    doubt: bool,
    /// It is a variable, a type or a procedure pointer.
    data: bool,
}

impl Callees {
    fn add(&mut self, at: At) {
        if !self.of.contains(&at) {
            self.of.push(at);
        }
    }
}

/// A value's type: the derived type it names, once found.
#[derive(Clone, Debug, PartialEq)]
enum Type {
    Intrinsic(String),
    /// By file and index, and whether it is a `class`.
    Derived(usize, u32, bool),
    /// A derived type the tree does not show, by the name it goes by.
    Outside(String),
}

struct Tree<'a> {
    facts: &'a [FileFacts],
    modules: HashMap<&'a str, Vec<At>>,
    /// Submodules by their module.
    submodules: HashMap<&'a str, Vec<At>>,
    /// Procedures outside every module.
    globals: HashMap<&'a str, Vec<At>>,
    /// Names of the procedures of the tree.
    names: HashSet<&'a str>,
    /// The `entry` statements of each name that no procedure has.
    entries: HashMap<&'a str, u32>,
    /// Operators an interface or a type of the tree defines.
    operators: HashSet<&'a str>,
    /// Types by the name of the type each extends.
    extended: HashMap<&'a str, Vec<(usize, u32)>>,
}

/// One file's questions, with the answers so far.
struct Asker<'a, 't> {
    tree: &'t Tree<'a>,
    file: usize,
    exports: RefCell<HashMap<(At, &'a str), Option<Found<'a>>>>,
    modules: RefCell<HashMap<&'a str, (Vec<At>, bool)>>,
    /// Types of arguments by where they are asked for and their address:
    /// each procedure of a generic name asks for the same ones, at every
    /// level of nested calls.
    values: RefCell<HashMap<(At, *const FortranValue), Valued>>,
}

/// A type and a rank, where known.
type Valued = Option<(Type, Option<u8>)>;

/// What was settled of a file's references.
#[derive(Default)]
struct Answers {
    calls: Vec<(usize, NsCall)>,
    added: Vec<(RefRecord, NsCall)>,
    /// References that read a variable.
    data: Vec<LocalBinding>,
    /// See [`FortranFacts::missed_entries`].
    missed: HashMap<u32, u32>,
}

/// Settles the calls of every Fortran file. A no-op without one.
pub fn settle(facts: &mut [FileFacts]) {
    if !facts.iter().any(|f| f.fortran.is_some()) {
        return;
    }
    let answers: Vec<(usize, Answers)> = {
        let tree = Tree::build(facts);
        (0..facts.len())
            .into_par_iter()
            .filter(|&fi| facts[fi].fortran.is_some())
            .map(|fi| (fi, Asker::new(&tree, fi).answers()))
            .collect()
    };
    for (fi, found) in answers {
        let f = &mut facts[fi];
        f.fortran = (!found.missed.is_empty()).then(|| {
            Box::new(FortranFacts {
                missed_entries: found.missed,
                ..Default::default()
            })
        });
        f.ns_calls.extend(found.calls);
        for (r, call) in found.added {
            f.ns_calls.insert(f.references.len(), call);
            f.references.push(r);
        }
        if !found.data.is_empty() {
            f.locals.extend(found.data);
            f.locals.sort_by_key(|b| (b.start_byte, b.end_byte));
        }
    }
}

/// How many leading directories two files share.
fn shared(a: &Path, b: &Path) -> usize {
    let dir = |p: &Path| p.parent().map(Path::to_path_buf).unwrap_or_default();
    dir(a)
        .components()
        .zip(dir(b).components())
        .take_while(|(x, y)| x == y)
        .count()
}

impl<'a> Tree<'a> {
    fn build(facts: &'a [FileFacts]) -> Self {
        let mut t = Tree {
            facts,
            modules: HashMap::new(),
            submodules: HashMap::new(),
            globals: HashMap::new(),
            names: HashSet::new(),
            entries: HashMap::new(),
            operators: HashSet::new(),
            extended: HashMap::new(),
        };
        for (fi, f) in facts.iter().enumerate() {
            let Some(x) = f.fortran.as_deref() else {
                continue;
            };
            for (si, s) in x.scopes.iter().enumerate() {
                let at = (fi, si as u32);
                match s.kind {
                    FortranScopeKind::Module => {
                        t.modules.entry(&s.name).or_default().push(at)
                    }
                    FortranScopeKind::Submodule => {
                        if let Some((m, _)) = &s.ancestor {
                            t.submodules.entry(m).or_default().push(at);
                        }
                    }
                    FortranScopeKind::Procedure | FortranScopeKind::ModuleProcedure => {
                        t.names.insert(&s.name);
                        if s.parent == 0 && !s.name.is_empty() {
                            t.globals.entry(&s.name).or_default().push(at);
                        }
                    }
                    _ => {}
                }
                for (name, of) in &s.names {
                    for e in of {
                        match e {
                            FortranEntity::Entry(p) => {
                                *t.entries.entry(name).or_default() += 1;
                                if si == 0 {
                                    t.globals.entry(name).or_default().push((fi, *p));
                                }
                            }
                            FortranEntity::Generic(_)
                                if name.starts_with("operator(") =>
                            {
                                t.operators.insert(name);
                            }
                            _ => {}
                        }
                    }
                }
            }
            for (ti, ty) in x.types.iter().enumerate() {
                if let Some(base) = &ty.extends {
                    t.extended.entry(base).or_default().push((fi, ti as u32));
                }
                t.operators.extend(
                    ty.generics
                        .keys()
                        .filter(|g| g.starts_with("operator("))
                        .map(String::as_str),
                );
            }
        }
        let names = &t.names;
        t.entries.retain(|e, _| !names.contains(e));
        t
    }

    fn fortran(&self, file: usize) -> &'a FortranFacts {
        self.facts[file]
            .fortran
            .as_deref()
            .expect("only Fortran files are asked about")
    }

    /// Whether a procedure or an `entry` of the tree has the name.
    fn has(&self, name: &str) -> bool {
        self.names.contains(name) || self.entries.contains_key(name)
    }

    fn scope(&self, at: At) -> &'a FortranScope {
        &self.fortran(at.0).scopes[at.1 as usize]
    }

    fn ty(&self, file: usize, index: u32) -> &'a FortranType {
        &self.fortran(file).types[index as usize]
    }

    /// Of `of`, those nearest to `file`, and whether there was a choice.
    /// What `file` holds itself is no guess.
    fn nearest(&self, file: usize, of: &[At]) -> (Vec<At>, bool) {
        let own: Vec<At> = of.iter().copied().filter(|a| a.0 == file).collect();
        if !own.is_empty() {
            let several = own.len() > 1;
            return (own, several);
        }
        if of.len() < 2 {
            return (of.to_vec(), false);
        }
        let from = self.facts[file].path.as_path();
        let near = |a: &At| shared(from, &self.facts[a.0].path);
        let best = of.iter().map(near).max();
        (
            of.iter()
                .copied()
                .filter(|a| Some(near(a)) == best)
                .collect(),
            true,
        )
    }
}

/// The numeric types, each wider than the one before.
const WIDTHS: [&str; 3] = ["integer", "real", "complex"];

fn width(ty: &str) -> Option<usize> {
    WIDTHS.iter().position(|w| *w == ty)
}

/// The rank of what is computed element by element of values of these ranks:
/// scalars go with an array of any.
fn conform(ranks: impl IntoIterator<Item = Option<u8>>) -> Option<u8> {
    let mut scalars = true;
    let mut array = None;
    for r in ranks {
        match r {
            Some(0) => {}
            None => scalars = false,
            Some(_) if array.is_some() && array != r => return None,
            Some(_) => array = r,
        }
    }
    array.or(scalars.then_some(0))
}

/// Whether the language, or most compilers, have a procedure of the name.
fn intrinsic(name: &str) -> bool {
    cgg_core::stdlib::stdlib_names("fortran").is_some_and(|s| s.contains(name))
}

/// Modules every compiler supplies.
fn intrinsic_module(name: &str) -> bool {
    matches!(
        name,
        "iso_c_binding" | "iso_fortran_env" | "omp_lib" | "omp_lib_kinds" | "openacc"
    ) || name.starts_with("ieee_")
}

impl<'a, 't> Asker<'a, 't> {
    fn new(tree: &'t Tree<'a>, file: usize) -> Self {
        Asker {
            tree,
            file,
            exports: RefCell::default(),
            modules: RefCell::default(),
            values: RefCell::default(),
        }
    }

    fn module(&self, name: &'a str) -> (Vec<At>, bool) {
        self.modules
            .borrow_mut()
            .entry(name)
            .or_insert_with(|| {
                let of = self.tree.modules.get(name).map_or(&[][..], Vec::as_slice);
                self.tree.nearest(self.file, of)
            })
            .clone()
    }

    /// What the `use` statements of a scope bring in as `name`.
    fn used(&self, scope: &'a FortranScope, name: &'a str, depth: usize) -> Found<'a> {
        let mut out = Found::default();
        for u in &scope.uses {
            // The module's own name for it.
            let mut wanted: Vec<&'a str> = u
                .renames
                .iter()
                .filter(|(local, _)| local == name)
                .map(|(_, of)| of.as_str())
                .collect();
            let listed = match &u.only {
                Some(only) => only.iter().any(|n| n == name),
                None => !u.renames.iter().any(|(_, of)| of == name),
            };
            if listed {
                wanted.push(name);
            }
            if wanted.is_empty() {
                continue;
            }
            let (modules, doubt) = if u.intrinsic {
                (Vec::new(), false)
            } else {
                self.module(&u.module)
            };
            if modules.is_empty() {
                if u.only.is_some() || wanted[0] != name {
                    out.outside.get_or_insert(u.module.clone());
                } else if !u.intrinsic && !intrinsic_module(&u.module) {
                    out.open = true;
                }
                continue;
            }
            for w in wanted {
                for m in &modules {
                    let mut found = self.exported(*m, w, depth + 1);
                    found.doubt |= doubt && !found.of.is_empty();
                    out.add(found);
                }
            }
        }
        out
    }

    /// What a module gives its users as `name`.
    fn exported(&self, module: At, name: &'a str, depth: usize) -> Found<'a> {
        let scope = self.tree.scope(module);
        let listed = scope.public_names.iter().any(|n| n == name);
        if scope.private && !listed || scope.private_names.iter().any(|n| n == name) {
            return Found::default();
        }
        if depth > MAX_DEPTH {
            return Found::default();
        }
        match self.exports.borrow().get(&(module, name)) {
            Some(Some(known)) => return known.clone(),
            // Two modules that use each other.
            Some(None) => return Found::default(),
            None => {}
        }
        self.exports.borrow_mut().insert((module, name), None);
        let found = self.declared(module, name, depth);
        self.exports
            .borrow_mut()
            .insert((module, name), Some(found.clone()));
        found
    }

    /// What `name` is in one scope: declared there, or used there. A
    /// generic interface adds to one it uses.
    fn declared(&self, at: At, name: &'a str, depth: usize) -> Found<'a> {
        let scope = self.tree.scope(at);
        let mut out = Found::default();
        if let Some(own) = scope.names.get(name) {
            out.of.extend(own.iter().map(|e| (at, e)));
            if !own.iter().any(|e| matches!(e, FortranEntity::Generic(_))) {
                return out;
            }
            let mut more = self.used(scope, name, depth);
            more.extended |= more.open || more.outside.is_some();
            (more.open, more.outside) = (false, None);
            out.add(more);
            return out;
        }
        let mut found = self.used(scope, name, depth);
        found.open |= scope.includes;
        found
    }

    /// What `name` means at `at`, by host and use association.
    fn lookup(&self, at: At, name: &'a str) -> Found<'a> {
        let mut out = Found::default();
        let mut at = at;
        for _ in 0..MAX_DEPTH {
            let scope = self.tree.scope(at);
            // The program units of a file are external procedures, whichever
            // file they are in ([`Self::global`]).
            if scope.kind == FortranScopeKind::File {
                break;
            }
            let found = self.declared(at, name, 0);
            if !found.of.is_empty() || found.outside.is_some() {
                return found;
            }
            out.open |= found.open;
            if scope.kind == FortranScopeKind::ModuleProcedure
                && let Some((body, e)) = self
                    .bodies(at, &scope.name)
                    .into_iter()
                    .find_map(|b| Some((b, self.tree.scope(b).names.get(name)?)))
            {
                out.of.extend(e.iter().map(|e| (body, e)));
                return out;
            }
            match scope.kind {
                FortranScopeKind::Submodule => match self.host(at) {
                    Some(h) => at = h,
                    None => {
                        out.open = true;
                        break;
                    }
                },
                _ => at = (at.0, scope.parent),
            }
        }
        out
    }

    /// The scope a submodule is in: its parent submodule, or its module.
    fn host(&self, at: At) -> Option<At> {
        let (module, parent) = self.tree.scope(at).ancestor.as_ref()?;
        if let Some(p) = parent {
            let of: Vec<At> = self
                .tree
                .submodules
                .get(module.as_str())?
                .iter()
                .copied()
                .filter(|a| self.tree.scope(*a).name == *p && *a != at)
                .collect();
            return self.tree.nearest(at.0, &of).0.first().copied();
        }
        let of = self.tree.modules.get(module.as_str())?;
        self.tree.nearest(at.0, of).0.first().copied()
    }

    /// The interface bodies of the separate module procedure `name` that
    /// the scope at `at`, in a submodule, holds.
    fn bodies(&self, at: At, name: &str) -> Vec<At> {
        let mut holder = (at.0, self.tree.scope(at).parent);
        for _ in 0..MAX_DEPTH {
            let scope = self.tree.scope(holder);
            let of: Vec<At> = scope
                .names
                .get(name)
                .into_iter()
                .flatten()
                .filter_map(|e| match e {
                    FortranEntity::Interface(s) => Some((holder.0, *s)),
                    _ => None,
                })
                .collect();
            if !of.is_empty() || scope.kind != FortranScopeKind::Submodule {
                return of;
            }
            match self.host(holder) {
                Some(h) => holder = h,
                None => break,
            }
        }
        Vec::new()
    }

    /// The procedures of the submodules of `module` that `name` is.
    fn separate(&self, module: At, name: &str) -> Vec<At> {
        // The scope the interface is in may itself be a submodule.
        let scope = self.tree.scope(module);
        let of = match &scope.ancestor {
            Some((m, _)) => m.as_str(),
            None => scope.name.as_str(),
        };
        let mut out = Vec::new();
        for sub in self.tree.submodules.get(of).into_iter().flatten() {
            for e in self.tree.scope(*sub).names.get(name).into_iter().flatten() {
                if let FortranEntity::Procedure(s) = e
                    && (self.tree.scope((sub.0, *s)).separate
                        || self.tree.scope((sub.0, *s)).kind
                            == FortranScopeKind::ModuleProcedure)
                {
                    out.push((sub.0, *s));
                }
            }
        }
        self.tree.nearest(module.0, &out).0
    }

    /// The external procedure `name`, as seen from this file.
    fn global(&self, name: &str) -> Callees {
        let of = self.tree.globals.get(name).map_or(&[][..], Vec::as_slice);
        let (of, doubt) = self.tree.nearest(self.file, of);
        Callees {
            of,
            doubt,
            data: false,
        }
    }

    /// The procedures `found` names. `call`: in a `call` statement.
    fn callees(
        &self,
        found: &Found<'a>,
        name: &str,
        call: bool,
        depth: usize,
    ) -> Callees {
        let mut out = Callees {
            doubt: found.doubt,
            ..Default::default()
        };
        let mut external = false;
        let mut plain = false;
        for (at, e) in &found.of {
            let scope = self.tree.scope(*at);
            let element = scope.elements.iter().any(|x| x == name);
            match e {
                // A scalar function that calls itself without `result(r)`.
                FortranEntity::Var(v)
                    if v.rank == Some(0)
                        && !element
                        && scope.is_function
                        && scope.name == name
                        && scope.result == name =>
                {
                    out.add(*at)
                }
                // `real :: f` says what the external function `f` returns.
                FortranEntity::Var(v) if v.data || call || element => out.data = true,
                FortranEntity::Var(_) => (external, plain) = (true, true),
                FortranEntity::Type(_) => out.data = true,
                FortranEntity::Procedure(s) | FortranEntity::Entry(s) => {
                    out.add((at.0, *s))
                }
                FortranEntity::External => external = true,
                // The interface of a procedure the caller passes.
                FortranEntity::Interface(_)
                    if scope.dummies.iter().any(|d| d == name) =>
                {
                    out.data = true
                }
                FortranEntity::Interface(s) => {
                    let body = self.tree.scope((at.0, *s));
                    let real = if body.separate {
                        self.separate(*at, name)
                    } else {
                        let g = self.global(name);
                        out.doubt |= g.doubt;
                        g.of
                    };
                    if real.is_empty() {
                        out.add((at.0, *s));
                    }
                    for r in real {
                        out.add(r);
                    }
                }
                FortranEntity::Generic(names) if depth < 4 => {
                    for n in names {
                        let inner = self.lookup(*at, n);
                        let c = if inner.of.is_empty() {
                            self.global(n)
                        } else {
                            self.callees(&inner, n, call, depth + 1)
                        };
                        out.doubt |= c.doubt;
                        for p in c.of {
                            out.add(p);
                        }
                    }
                }
                FortranEntity::Generic(_) => {}
            }
        }
        if external && out.of.is_empty() && !out.data {
            let g = self.global(name);
            out.data |= plain && g.of.is_empty();
            out.doubt |= g.doubt;
            out.of = g.of;
        }
        // A `call` runs a subroutine, a reference a function.
        let fits = |a: &At| {
            let s = self.tree.scope(*a);
            s.kind == FortranScopeKind::ModuleProcedure || s.is_function != call
        };
        out.of.retain(fits);
        out
    }

    // ---- types ------------------------------------------------------------

    fn type_named(&self, at: At, name: &'a str) -> Option<(usize, u32)> {
        self.lookup(at, name).of.iter().find_map(|(at, e)| match e {
            FortranEntity::Type(t) => Some((at.0, *t)),
            _ => None,
        })
    }

    fn resolve_type(&self, at: At, t: &'a FortranTypeRef) -> Option<Type> {
        if t.base == "type" {
            return Some(match self.type_named(at, &t.name) {
                Some((f, i)) => Type::Derived(f, i, t.class),
                None => Type::Outside(t.name.clone()),
            });
        }
        (t.base != "*").then(|| Type::Intrinsic(t.base.clone()))
    }

    /// The type `t` extends.
    fn base(&self, file: usize, index: u32) -> Option<(usize, u32)> {
        let t = self.tree.ty(file, index);
        let found = self.type_named((file, t.scope), t.extends.as_deref()?)?;
        (found != (file, index)).then_some(found)
    }

    /// The type and those it extends, itself first.
    fn line(&self, file: usize, index: u32) -> Vec<(usize, u32)> {
        let mut out = vec![(file, index)];
        while let Some(b) = self.base(out[out.len() - 1].0, out[out.len() - 1].1) {
            if out.contains(&b) || out.len() > MAX_DEPTH {
                break;
            }
            out.push(b);
        }
        out
    }

    /// The type and rank of the designator `path` at `at`.
    fn typed(
        &self,
        at: At,
        path: &'a [FortranSeg],
        depth: usize,
    ) -> Option<(Type, Option<u8>)> {
        let (first, rest) = path.split_first()?;
        if depth > 8 {
            return None;
        }
        let found = self.lookup(at, &first.name);
        let var = found.of.iter().find_map(|(at, e)| match e {
            FortranEntity::Var(v) => Some((*at, v)),
            _ => None,
        });
        let (mut ty, mut rank) = match var {
            // A range is of a variable: a section, or a substring.
            Some((v_at, v))
                if v.data
                    || matches!(
                        first.index,
                        FortranIndex::None | FortranIndex::Section(_)
                    ) =>
            {
                self.variable(v_at, v, depth)?
            }
            // A function's result, or a value a constructor builds.
            _ if first.index != FortranIndex::None && !found.extended => {
                let c = self.callees(&found, &first.name, false, 0);
                let mut results = c.of.iter().map(|a| {
                    let s = self.tree.scope(*a);
                    let v = s.names.get(&s.result)?.iter().find_map(|e| match e {
                        FortranEntity::Var(v) => Some(v),
                        _ => None,
                    })?;
                    self.variable(*a, v, depth)
                });
                let one = match results.next() {
                    Some(r) => {
                        let r = r?;
                        if results.any(|o| o.is_none_or(|o| o.0 != r.0)) {
                            return None;
                        }
                        r
                    }
                    None => {
                        let (f, i) = found.of.iter().find_map(|(at, e)| match e {
                            FortranEntity::Type(t) => Some((at.0, *t)),
                            _ => None,
                        })?;
                        (Type::Derived(f, i, false), Some(0))
                    }
                };
                return self.members(one, rest, depth);
            }
            None if rest.is_empty() && found.of.is_empty() => {
                return self.implicit(at, &found, &first.name);
            }
            _ => return None,
        };
        rank = indexed(rank, first.index);
        (ty, rank) = self.members((ty, rank), rest, depth)?;
        Some((ty, rank))
    }

    fn variable(
        &self,
        at: At,
        v: &'a FortranVar,
        depth: usize,
    ) -> Option<(Type, Option<u8>)> {
        match &v.ty {
            Some(t) => Some((self.resolve_type(at, t)?, v.rank)),
            None if !v.stands_for.is_empty() => {
                // The construct's own name does not hide what it names.
                let outer = (at.0, self.tree.scope(at).parent);
                self.typed(outer, &v.stands_for, depth + 1)
            }
            None => None,
        }
    }

    /// Follows components.
    fn members(
        &self,
        from: (Type, Option<u8>),
        path: &'a [FortranSeg],
        depth: usize,
    ) -> Option<(Type, Option<u8>)> {
        let (mut ty, mut rank) = from;
        for seg in path {
            let Type::Derived(f, i, _) = ty else {
                return None;
            };
            let mut next = None;
            for (tf, ti) in self.line(f, i) {
                let t = self.tree.ty(tf, ti);
                if let Some(v) = t.components.get(&seg.name) {
                    next = Some(self.variable((tf, t.scope), v, depth)?);
                    break;
                }
                // The part a type inherits goes by its parent's name.
                if t.extends.as_deref() == Some(seg.name.as_str())
                    && let Some((bf, bi)) = self.base(tf, ti)
                {
                    next = Some((Type::Derived(bf, bi, false), Some(0)));
                    break;
                }
            }
            let (t, own) = next?;
            let own = indexed(own, seg.index);
            // `a%b` of an array `a` is an array.
            rank = match (rank, own) {
                (Some(0), r) | (r, Some(0)) => r,
                _ => None,
            };
            ty = t;
        }
        Some((ty, rank))
    }

    // ---- bindings ---------------------------------------------------------

    /// The binding `name` of a type, or of one it extends: the type that
    /// declares it.
    fn binding(&self, file: usize, index: u32, name: &str) -> Option<(usize, u32)> {
        self.line(file, index).into_iter().find(|(f, i)| {
            let t = self.tree.ty(*f, *i);
            t.bindings.contains_key(name) || t.generics.contains_key(name)
        })
    }

    /// The types that extend this one, directly or not.
    fn below(&self, file: usize, index: u32) -> Vec<(usize, u32)> {
        let mut out: Vec<(usize, u32)> = Vec::new();
        let mut from = vec![(file, index)];
        while let Some((f, i)) = from.pop() {
            let name = self.tree.ty(f, i).name.as_str();
            for &(cf, ci) in self.tree.extended.get(name).into_iter().flatten() {
                if !out.contains(&(cf, ci)) && self.base(cf, ci) == Some((f, i)) {
                    out.push((cf, ci));
                    from.push((cf, ci));
                }
            }
        }
        out.sort_unstable();
        out
    }

    /// The procedures `name` is bound to in a type, each with the dummy
    /// argument the object is passed as (`None`: `nopass`).
    fn bound(
        &self,
        file: usize,
        index: u32,
        name: &str,
        depth: usize,
        out: &mut Vec<(At, Option<usize>)>,
        doubt: &mut bool,
    ) {
        let Some((f, i)) = self.binding(file, index, name) else {
            return;
        };
        let t = self.tree.ty(f, i);
        let at = (f, t.scope);
        if t.generics.contains_key(name) {
            // A type adds to the generic name it inherits, and may override
            // each of its bindings.
            let line = self.line(file, index);
            let of = line.iter().filter_map(|(f, i)| {
                (depth < 4).then(|| self.tree.ty(*f, *i).generics.get(name))?
            });
            for b in of.flatten() {
                self.bound(file, index, b, depth + 1, out, doubt);
            }
            return;
        }
        let b = &t.bindings[name];
        let found = self.lookup(at, &b.target);
        let mut procedures: Vec<At> = Vec::new();
        for call in [true, false] {
            let c = self.callees(&found, &b.target, call, 0);
            *doubt |= c.doubt;
            procedures.extend(c.of);
        }
        if b.deferred {
            // Which type the object has is known when it runs.
            let mut bodies = Vec::new();
            for (cf, ci) in self.below(f, i) {
                let c = self.tree.ty(cf, ci);
                if c.bindings.get(name).is_some_and(|b| !b.deferred) {
                    self.bound(cf, ci, name, depth + 1, &mut bodies, doubt);
                }
            }
            if !bodies.is_empty() {
                *doubt = true;
                for b in bodies {
                    if !out.contains(&b) {
                        out.push(b);
                    }
                }
                return;
            }
        }
        for p in procedures {
            let passed = (!b.nopass).then(|| {
                b.pass
                    .as_ref()
                    .and_then(|n| self.dummies(p).iter().position(|d| d == n))
                    .unwrap_or(0)
            });
            if !out.contains(&(p, passed)) {
                out.push((p, passed));
            }
        }
    }

    // ---- arguments --------------------------------------------------------

    /// The dummy arguments of a procedure: a `module procedure`'s are its
    /// interface's.
    fn dummies(&self, p: At) -> &'a [String] {
        &self.tree.scope(self.signature(p)).dummies
    }

    fn signature(&self, p: At) -> At {
        let s = self.tree.scope(p);
        if s.kind == FortranScopeKind::ModuleProcedure {
            return self.bodies(p, &s.name).first().copied().unwrap_or(p);
        }
        p
    }

    /// Whether the procedure can take the arguments. `sure`: every type is
    /// known to match, not only not known to differ.
    fn takes(
        &self,
        p: At,
        passed: Option<usize>,
        at: At,
        args: &'a [FortranArg],
        sure: bool,
    ) -> bool {
        let p = self.signature(p);
        let scope = self.tree.scope(p);
        if scope.open_dummies || scope.kind == FortranScopeKind::ModuleProcedure {
            return !sure;
        }
        let dummies: Vec<&'a String> = scope
            .dummies
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != passed)
            .map(|(_, d)| d)
            .collect();
        if args.len() > dummies.len() {
            return false;
        }
        let mut given = vec![false; dummies.len()];
        for (i, a) in args.iter().enumerate() {
            let slot = match &a.keyword {
                Some(k) => match dummies.iter().position(|d| *d == k) {
                    Some(s) => s,
                    None => return false,
                },
                None => i,
            };
            given[slot] = true;
            let var = scope.names.get(dummies[slot]).and_then(|es| {
                es.iter().find_map(|e| match e {
                    FortranEntity::Var(v) => Some(v),
                    _ => None,
                })
            });
            match var.and_then(|v| self.matches(p, v, scope.elemental, at, &a.value)) {
                Some(true) => {}
                Some(false) => return false,
                None if sure => return false,
                None => {}
            }
        }
        dummies.iter().zip(given).all(|(d, given)| {
            given
                || scope
                    .names
                    .get(*d)
                    .into_iter()
                    .flatten()
                    .any(|e| matches!(e, FortranEntity::Var(v) if v.optional))
        })
    }

    /// Whether a value can be passed for a dummy argument, when both types
    /// are known. Kinds are not compared.
    fn matches(
        &self,
        p: At,
        dummy: &'a FortranVar,
        elemental: bool,
        at: At,
        value: &'a FortranValue,
    ) -> Option<bool> {
        let (ty, rank) = self.value_type(at, value)?;
        let want = dummy.ty.as_ref()?;
        if want.base == "*" {
            return Some(true);
        }
        let same = match (self.resolve_type(p, want)?, ty) {
            (Type::Intrinsic(a), Type::Intrinsic(b)) => a == b,
            (Type::Derived(af, ai, class), Type::Derived(bf, bi, _)) => {
                (af, ai) == (bf, bi) || class && self.line(bf, bi).contains(&(af, ai))
            }
            (Type::Intrinsic(_), _) | (_, Type::Intrinsic(_)) => false,
            // A type of another project, or one extending it.
            _ => return None,
        };
        if !same {
            return Some(false);
        }
        if elemental {
            return Some(true);
        }
        Some(dummy.rank? == rank?)
    }

    fn value_type(&self, at: At, value: &'a FortranValue) -> Option<(Type, Option<u8>)> {
        let key = (at, std::ptr::from_ref(value));
        if let Some(known) = self.values.borrow().get(&key) {
            return known.clone();
        }
        let of = match value {
            FortranValue::Unknown => return None,
            FortranValue::Literal(t) => {
                return Some((Type::Intrinsic(t.clone()), Some(0)));
            }
            FortranValue::Operation(o, of) => self.operation(at, o, of),
            FortranValue::Intrinsic(path, args) => self.intrinsic(at, path, args),
            FortranValue::Array(first) => {
                self.value_type(at, first).map(|(t, _)| (t, Some(1)))
            }
            FortranValue::Name(path) => self.typed(at, path, 0),
        };
        self.values.borrow_mut().insert(key, of.clone());
        of
    }

    /// The type an undeclared variable has by its first letter, where no
    /// `implicit` statement is in force and the name can be nothing else.
    fn implicit(
        &self,
        at: At,
        found: &Found<'a>,
        name: &str,
    ) -> Option<(Type, Option<u8>)> {
        if found.open
            || found.outside.is_some()
            || self.tree.has(name)
            || intrinsic(name)
            || self.broken(at)
        {
            return None;
        }
        let mut at = at;
        loop {
            let s = self.tree.scope(at);
            match s.kind {
                FortranScopeKind::File => break,
                FortranScopeKind::Submodule
                | FortranScopeKind::ModuleProcedure
                | FortranScopeKind::InterfaceBody => return None,
                _ if s.implicit => return None,
                _ => at.1 = s.parent,
            }
        }
        let integer = matches!(name.as_bytes().first(), Some(b'i'..=b'n'));
        let base = if integer { "integer" } else { "real" };
        Some((Type::Intrinsic(base.into()), Some(0)))
    }

    /// The value of one of the language's operators; `None` where a
    /// procedure of the program or of another project may define it.
    fn operation(
        &self,
        at: At,
        operator: &str,
        operands: &'a [FortranValue],
    ) -> Option<(Type, Option<u8>)> {
        let mut types = Vec::new();
        let mut ranks = Vec::new();
        for o in operands {
            match self.value_type(at, o) {
                Some((Type::Intrinsic(t), r)) => {
                    types.push(t);
                    ranks.push(r);
                }
                Some(_) => return None,
                None => ranks.push(None),
            }
        }
        let known = types.len() == operands.len();
        let all = |of: &str| types.iter().all(|t| t == of);
        let numeric = types.iter().map(|t| width(t)).collect::<Option<Vec<_>>>();
        let ty = match operator {
            "operator(+)" | "operator(-)" | "operator(*)" | "operator(/)"
            | "operator(**)" => {
                if !known {
                    return None;
                }
                WIDTHS[numeric?.into_iter().max()?]
            }
            // An operand of unknown type may bring its own operator.
            _ if !known && self.tree.operators.contains(operator) => return None,
            "operator(//)" if !types.is_empty() && all("character") => "character",
            "operator(//)" => return None,
            "operator(.and.)" | "operator(.or.)" | "operator(.not.)"
            | "operator(.eqv.)" | "operator(.neqv.)"
                if all("logical") =>
            {
                "logical"
            }
            o if o.starts_with("operator(.") => return None,
            _ if numeric.is_some() || all("character") => "logical",
            _ => return None,
        };
        Some((Type::Intrinsic(ty.into()), conform(ranks)))
    }

    /// The result of an intrinsic function, unless a declaration hides it or
    /// an argument may belong to an overload of it.
    fn intrinsic(
        &self,
        at: At,
        path: &'a [FortranSeg],
        args: &'a [FortranArg],
    ) -> Option<(Type, Option<u8>)> {
        let name = path.first()?.name.as_str();
        let found = self.lookup(at, name);
        let generic = |(_, e): &Entity<'a>| matches!(e, FortranEntity::Generic(_));
        if !found.of.is_empty() {
            // A generic of the tree extends the intrinsic.
            let of = self.callees(&found, name, false, 0).of;
            let can = |sure| of.iter().any(|p| self.takes(*p, None, at, args, sure));
            if !found.of.iter().all(generic) || can(true) {
                return self.typed(at, path, 0);
            }
            if can(false) {
                return None;
            }
        }
        if found.outside.is_some() {
            return None;
        }
        let given: Vec<_> = args.iter().map(|a| self.value_type(at, &a.value)).collect();
        let foreign = |g: &Option<(Type, Option<u8>)>| match g {
            Some((Type::Intrinsic(_), _)) => false,
            Some(_) => true,
            None => found.open,
        };
        if given.iter().any(foreign) {
            return None;
        }
        let first = || match given.first() {
            Some(Some((Type::Intrinsic(t), _))) => Some(t.clone()),
            _ => None,
        };
        let ranks = || conform(given.iter().map(|g| g.as_ref().and_then(|g| g.1)));
        // `sum(z, 1)` and `sum(z, dim=1)` give an array of any rank less one.
        let reduced = args.len() == 1
            || args[1..]
                .iter()
                .all(|a| a.keyword.as_deref() == Some("mask"))
            || name == "size";
        let (ty, rank) = match intrinsic_result(name)? {
            FortranResult::Elemental(t) => (t.to_string(), ranks()),
            FortranResult::Scalar(t) => (t.to_string(), Some(0)),
            FortranResult::AsArgument => match first()? {
                t if name == "abs" && t == "complex" => ("real".into(), ranks()),
                t => (t, ranks()),
            },
            FortranResult::Reduction => (first()?, reduced.then_some(0)),
            FortranResult::ReductionTo(t) => (t.to_string(), reduced.then_some(0)),
        };
        Some((Type::Intrinsic(ty), rank))
    }

    /// Of the procedures of one generic name, those that can take the
    /// arguments. Where none seems to, all of them, or none if the name has
    /// more procedures than the tree shows.
    fn narrowed(
        &self,
        of: Vec<(At, Option<usize>)>,
        at: At,
        args: &'a [FortranArg],
        extended: bool,
    ) -> Vec<(At, Option<usize>)> {
        if of.len() < 2 && !extended {
            return of;
        }
        let fit: Vec<_> = of
            .iter()
            .copied()
            .filter(|(p, passed)| self.takes(*p, *passed, at, args, false))
            .collect();
        if fit.is_empty() && !extended { of } else { fit }
    }

    // ---- sites ------------------------------------------------------------

    fn defs(&self, of: &[At]) -> Vec<(FileId, u32)> {
        let mut out: Vec<(FileId, u32)> = Vec::new();
        for a in of {
            if let Some(d) = self.tree.scope(*a).def {
                let d = (self.tree.facts[a.0].file, d);
                if !out.contains(&d) {
                    out.push(d);
                }
            }
        }
        out
    }

    fn answers(&self) -> Answers {
        let mut out = Answers::default();
        let f = &self.tree.facts[self.file];
        let mut refs: HashMap<(u32, &str), usize> = HashMap::new();
        for (i, r) in f.references.iter().enumerate() {
            if r.receiver_hint.is_empty() {
                refs.entry((r.site_byte, r.name.as_str())).or_insert(i);
            }
        }
        for s in &self.tree.fortran(self.file).sites {
            match (s.kind, s.path.as_slice()) {
                (FortranSiteKind::Call | FortranSiteKind::Reference, [name]) => {
                    if let Some(&ri) = refs.get(&(s.byte, name.name.as_str())) {
                        self.bare(s, name, ri, &mut out);
                    }
                }
                (FortranSiteKind::Call | FortranSiteKind::Reference, _) => {
                    self.member(s, &mut out)
                }
                (FortranSiteKind::Value | FortranSiteKind::Named, [name]) => {
                    self.value(s, name, &mut out)
                }
                (FortranSiteKind::Operator, [name]) => self.operator(s, name, &mut out),
                _ => {}
            }
        }
        out
    }

    /// Records a call that reaches none of the `entry` statements of its name.
    fn missed(&self, s: &FortranSite, name: &str, out: &mut Answers) {
        if let Some(n) = self.tree.entries.get(name) {
            out.missed.insert(s.byte, *n);
        }
    }

    /// `call f(…)`, `f(…)`.
    fn bare(
        &self,
        s: &'a FortranSite,
        name: &'a FortranSeg,
        ri: usize,
        out: &mut Answers,
    ) {
        let at = (self.file, s.scope);
        let call = s.kind == FortranSiteKind::Call;
        let n = name.name.as_str();
        let found = self.lookup(at, n);
        if let Some(m) = found.outside.as_ref().filter(|_| found.of.is_empty()) {
            // Another project's.
            if self.tree.has(n) {
                out.calls
                    .push((ri, NsCall::new(format!("{m}.{n}"), Vec::new())));
            }
            return;
        }
        let generic = found
            .of
            .iter()
            .any(|(_, e)| matches!(e, FortranEntity::Generic(_)));
        let mut c = self.callees(&found, n, call, 0);
        let constructs = found
            .of
            .iter()
            .any(|(_, e)| matches!(e, FortranEntity::Type(_)));
        if generic {
            let all: Vec<_> = c.of.iter().map(|p| (*p, None)).collect();
            if constructs
                && !all
                    .iter()
                    .any(|(p, _)| self.takes(*p, None, at, &s.args, false))
            {
                // `t(1, 2)` builds a `t` from its components.
                c.of.clear();
            } else {
                let extended = found.extended || intrinsic(n);
                c.data = false;
                c.of = self
                    .narrowed(all, at, &s.args, extended)
                    .into_iter()
                    .map(|(p, _)| p)
                    .collect();
            }
        }
        if c.data {
            out.data.push(LocalBinding {
                name: n.to_string(),
                start_byte: s.byte,
                end_byte: s.byte + 1,
                decl_byte: s.byte,
                // No definition is in scope: a function may hold its own
                // result in an array of its name.
                param: true,
            });
            return;
        }
        if found.of.is_empty() {
            let host = self.host_scope(at);
            if host.elements.iter().any(|e| e == n) {
                return;
            }
            let broken = self.broken(at);
            c = self.global(n);
            c.of.retain(|a| self.tree.scope(*a).is_function != call);
            let elsewhere = c.of.iter().any(|a| a.0 != self.file);
            // A compiler's own `flush` or `exit`, unless declared.
            c.doubt |= elsewhere && (found.open || broken || intrinsic(n));
            if c.of.is_empty() {
                if (!found.open && !broken && self.tree.has(n))
                    || self.tree.entries.contains_key(n)
                {
                    self.missed(s, n, out);
                    out.calls.push((ri, NsCall::new(n.to_string(), Vec::new())));
                }
                return;
            }
        }
        if c.of.is_empty() {
            if !self.tree.has(n) {
                return;
            }
            self.missed(s, n, out);
        }
        out.calls.push((
            ri,
            NsCall {
                qn: n.to_string(),
                defs: self.defs(&c.of),
                doubtful: c.doubt,
            },
        ));
    }

    /// The program unit or procedure around `at`.
    fn host_scope(&self, at: At) -> &'a FortranScope {
        let mut at = at;
        loop {
            let s = self.tree.scope(at);
            if s.kind != FortranScopeKind::Block {
                return s;
            }
            at.1 = s.parent;
        }
    }

    /// Whether the parser lost part of a scope around `at`.
    fn broken(&self, at: At) -> bool {
        let mut at = at;
        while at.1 != 0 {
            let s = self.tree.scope(at);
            if s.broken {
                return true;
            }
            at.1 = s.parent;
        }
        false
    }

    /// `x%m(…)`.
    fn member(&self, s: &'a FortranSite, out: &mut Answers) {
        let at = (self.file, s.scope);
        let Some((last, on)) = s.path.split_last() else {
            return;
        };
        let call = s.kind == FortranSiteKind::Call;
        let ty = self.typed(at, on, 0).map(|(t, _)| t);
        let mut of: Vec<(At, Option<usize>)> = Vec::new();
        let mut doubt = false;
        if let Some(Type::Derived(f, i, _)) = ty {
            self.bound(f, i, &last.name, 0, &mut of, &mut doubt);
            of.retain(|(p, _)| {
                let s = self.tree.scope(*p);
                s.kind == FortranScopeKind::ModuleProcedure || s.is_function != call
            });
            of = self.narrowed(of, at, &s.args, false);
        }
        if of.is_empty() && !call {
            // A component's element.
            return;
        }
        let receiver = on
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>()
            .join("%");
        let procedures: Vec<At> = of.iter().map(|(p, _)| *p).collect();
        out.added.push((
            RefRecord {
                name: last.name.clone(),
                receiver_hint: receiver,
                dot_call: true,
                site_line: s.line,
                site_byte: s.byte,
                ..Default::default()
            },
            NsCall {
                qn: last.name.clone(),
                defs: self.defs(&procedures),
                doubtful: doubt,
            },
        ));
    }

    /// A procedure named as a value, or by a type or a generic interface.
    fn value(&self, s: &'a FortranSite, name: &'a FortranSeg, out: &mut Answers) {
        let at = (self.file, s.scope);
        let n = name.name.as_str();
        if !self.tree.has(n) {
            return;
        }
        let found = self.lookup(at, n);
        let mut of: Vec<At> = Vec::new();
        for call in [true, false] {
            let c = self.callees(&found, n, call, 0);
            if c.data {
                return;
            }
            of.extend(c.of);
        }
        if of.is_empty() && found.of.is_empty() && s.kind == FortranSiteKind::Named {
            of = self.global(n).of;
        }
        let defs = self.defs(&of);
        if defs.is_empty() {
            return;
        }
        out.added.push((
            RefRecord {
                name: n.to_string(),
                receiver_hint: VALUE_REF_HINT.to_string(),
                site_line: s.line,
                site_byte: s.byte,
                ..Default::default()
            },
            NsCall::new(n.to_string(), defs),
        ));
    }

    /// `a .op. b`, `a = b`: the procedures of the generic operator, or a
    /// generic binding of an operand's type, that take the operands.
    fn operator(&self, s: &'a FortranSite, name: &'a FortranSeg, out: &mut Answers) {
        let at = (self.file, s.scope);
        let n = name.name.as_str();
        // One the program defines (`.dot.`); the others are the language's
        // own unless both operands match.
        let defined = n.starts_with("operator(.")
            && !matches!(
                n,
                "operator(.and.)"
                    | "operator(.or.)"
                    | "operator(.not.)"
                    | "operator(.eqv.)"
                    | "operator(.neqv.)"
            );
        let found = self.lookup(at, n);
        let mut c = self.callees(&found, n, n == "assignment(=)", 0);
        let mut doubt = c.doubt;
        for a in &s.args {
            let FortranValue::Name(path) = &a.value else {
                continue;
            };
            let Some((Type::Derived(f, i, _), _)) = self.typed(at, path, 0) else {
                continue;
            };
            let mut of = Vec::new();
            self.bound(f, i, n, 0, &mut of, &mut doubt);
            // The operands are the arguments, the object among them.
            for (p, _) in of {
                c.add(p);
            }
        }
        let of: Vec<At> =
            c.of.iter()
                .copied()
                .filter(|p| self.takes(*p, None, at, &s.args, !defined))
                .collect();
        let of = if of.is_empty() && defined { c.of } else { of };
        let defs = self.defs(&of);
        if defs.is_empty() {
            return;
        }
        out.added.push((
            RefRecord {
                name: n.to_string(),
                site_line: s.line,
                site_byte: s.byte,
                ..Default::default()
            },
            NsCall {
                qn: n.to_string(),
                defs,
                doubtful: doubt,
            },
        ));
    }
}

/// The rank of a variable read with an argument list.
fn indexed(rank: Option<u8>, index: FortranIndex) -> Option<u8> {
    match index {
        FortranIndex::None => rank,
        FortranIndex::Scalars => Some(0),
        FortranIndex::Section(n) => rank.map(|r| r.min(n)),
        FortranIndex::Other => None,
    }
}
