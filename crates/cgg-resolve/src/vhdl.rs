//! VHDL: instantiations and subprogram calls (`plugins/vhdl.rs`).
//!
//! This is the one resolver of VHDL sites, for calls inside a file and
//! across files alike; names arrive folded to lower case
//! ([`crate::case_fold`]).
//!
//! - An entity reaches its architectures: `high` when it has one.
//! - `entity lib.x` and `configuration lib.c` reach the entity;
//!   `component x` (and `u : x`) the entity of the component's name, which
//!   default binding picks, unless a configuration binds it to another.
//! - A subprogram is looked up from the caller's region outward (process,
//!   architecture, entity; a package body), then in the packages the file,
//!   the entity's file or a context clause uses, then through the package
//!   the call writes. A signal, port, constant or type of the name hides
//!   those further out: `f(x)` is then an element of it. Overloads are
//!   narrowed by argument count, formal names and the types of the
//!   arguments ([`crate::vhdl_types`]); an argument whose type is not known
//!   rules none out. What is left is bound at `medium`, one at `high`.
//! - A name alone (`zero`) calls a function that needs no argument, when
//!   nothing nearer and no enumeration literal has that name.
//! - `ieee` and `std` are outside the tree, whatever the tree declares.
//! - A unit several files declare (a testbench copy, an alternative
//!   implementation) is the nearest one, at `medium`; which of several as
//!   near is built is the project file's, so each is reached.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use cgg_core::audit::{AuditUnresolvedCall, UnresolvedReason};
use cgg_core::graph::{CallEdge, Confidence, Uncertainty, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_core::{
    FileFacts, VhdlArg, VhdlExpr, VhdlFacts, VhdlParam, VhdlPart, VhdlSite, VhdlTypeDef,
    VhdlUse,
};

use rustc_hash::FxHashMap;

use crate::cross_file::{CrossFileOutput, enclosing_callable_id};
use crate::vhdl_types::{Fit, Place, Ty};

/// Libraries every tool supplies, never this tree's.
pub(crate) const STANDARD_LIBRARIES: &[&str] = &["ieee", "std"];

pub(crate) struct Subprogram<'a> {
    id: CallableId,
    file: FileId,
    region: &'a str,
    pub(crate) params: &'a [VhdlParam],
    /// The path of the type it returns; `None` for a procedure.
    returns: Option<&'a str>,
    /// The block or generate statement it is declared in.
    inside: Option<(u32, u32)>,
}

/// The types of a subprogram's parameters and result.
#[derive(Default)]
pub(crate) struct Signature {
    params: Vec<Option<Ty>>,
    pub(crate) returns: Option<Ty>,
}

/// A signal, constant, variable, file, port, generic, parameter or type.
pub(crate) struct Object<'a> {
    pub(crate) file: FileId,
    pub(crate) ty: &'a str,
    pub(crate) source: Option<&'a VhdlExpr>,
    pub(crate) inside: Option<(u32, u32)>,
    private: bool,
}

/// A subprogram of a name, and how far out it is declared.
#[derive(Clone, Copy)]
pub(crate) struct Candidate {
    pub(crate) of: u32,
    level: (u32, u32),
}

/// What a name can mean where it is written.
#[derive(Default)]
pub(crate) struct Lookup<'a, 'u> {
    pub(crate) subprograms: Vec<Candidate>,
    /// The types declaring it as an enumeration literal.
    pub(crate) literals: Vec<Ty>,
    /// The object or type, with its region, when nothing else has the name.
    pub(crate) object: Option<(&'u Object<'a>, &'u str)>,
}

impl Lookup<'_, '_> {
    pub(crate) fn is_empty(&self) -> bool {
        self.subprograms.is_empty() && self.literals.is_empty() && self.object.is_none()
    }
}

/// The overloads a call can be of.
#[derive(Default)]
pub(crate) struct Narrowed {
    pub(crate) fits: Vec<Candidate>,
    /// One is left, and it takes arguments of just these types.
    pub(crate) sure: bool,
    /// Each has a parameter of another type than its argument.
    pub(crate) none_fits: bool,
    /// Picked by where the copy of the unit is.
    copy: bool,
}

/// `region` and those around it, innermost first.
pub(crate) fn outward(region: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(region), |r| r.rsplit_once('.').map(|(p, _)| p))
}

/// `a.b.c` of a name that is only identifiers.
pub(crate) fn plain_path(parts: &[VhdlPart]) -> Option<String> {
    let ids: Option<Vec<&str>> = parts
        .iter()
        .map(|p| match p {
            VhdlPart::Id(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    ids.map(|i| i.join("."))
}

/// Everything a region declares under one name.
#[derive(Default)]
pub(crate) struct Declared<'a> {
    subprograms: Vec<u32>,
    objects: Vec<Object<'a>>,
    pub(crate) types: Vec<u32>,
    /// The types that have it as an enumeration literal.
    literals: Vec<u32>,
}

/// A package a use clause names, and the one name it takes from it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Used<'a> {
    pub(crate) package: &'a str,
    pub(crate) name: Option<&'a str>,
    /// Of the standard libraries; with an empty `package`, any of them.
    pub(crate) standard: bool,
}

/// Where a name is declared.
#[derive(Default)]
struct Declarations<'a> {
    regions: FxHashMap<&'a str, Declared<'a>>,
    /// The packages among `regions`.
    packages: Vec<&'a str>,
}

pub(crate) struct TypeDecl<'a> {
    pub(crate) file: FileId,
    pub(crate) region: &'a str,
    pub(crate) name: &'a str,
    pub(crate) def: &'a VhdlTypeDef,
}

struct Architecture {
    id: CallableId,
    file: FileId,
}

struct Entity {
    id: CallableId,
    file: FileId,
    line: u32,
    byte: u32,
}

/// The design units of the run.
#[derive(Default)]
pub(crate) struct VhdlUnits<'a> {
    paths: HashMap<FileId, &'a Path>,
    units: HashMap<FileId, &'a VhdlFacts>,
    entities: HashMap<&'a str, Vec<Entity>>,
    /// By entity name.
    architectures: HashMap<&'a str, Vec<Architecture>>,
    pub(crate) subprograms: Vec<Subprogram<'a>>,
    /// Of each of `subprograms`.
    pub(crate) signatures: Vec<Signature>,
    names: FxHashMap<&'a str, Declarations<'a>>,
    /// Names of the functions that need no argument.
    without_arguments: HashSet<&'a str>,
    pub(crate) types: Vec<TypeDecl<'a>>,
    /// Symbols the tree defines as operators.
    pub(crate) operators: HashSet<&'a str>,
    /// File and region → the packages the use clauses of just that region
    /// make visible.
    visible: FxHashMap<(FileId, &'a str), Vec<Used<'a>>>,
    packages: HashSet<&'a str>,
    /// Packages whose declaration is in the tree, and what it lists.
    exports: HashMap<&'a str, HashSet<&'a str>>,
    instances: HashMap<&'a str, &'a str>,
    /// Context name → its use clauses and the contexts it refers to.
    contexts: HashMap<&'a str, (Vec<&'a VhdlUse>, Vec<&'a VhdlUse>)>,
    configurations: HashMap<&'a str, BTreeSet<&'a str>>,
    /// Component → the entities configurations bind it to.
    bindings: HashMap<&'a str, BTreeSet<&'a str>>,
    /// Libraries the tree's own packages are used through.
    libraries: HashSet<&'a str>,
}

/// An object whose type is not known.
static UNKNOWN: Object<'static> = Object {
    file: FileId::new(0),
    ty: "",
    source: None,
    inside: None,
    private: false,
};

/// Several candidates: a guess at each, up to the fan-out cap.
fn several(ids: Vec<CallableId>, cap: usize) -> Found {
    if ids.len() > cap {
        return Found::Refused(UnresolvedReason::FanoutCapExceeded {
            candidates: ids.len() as u32,
        });
    }
    Found::Guess(ids, Uncertainty::Candidates)
}

/// What a lookup found.
enum Found {
    One(CallableId),
    /// Overloads, or a copy picked by where it is.
    Guess(Vec<CallableId>, Uncertainty),
    /// Candidates, none of them chosen.
    Refused(UnresolvedReason),
    Nothing,
}

impl<'a> VhdlUnits<'a> {
    pub(crate) fn build(
        facts: &'a [FileFacts],
        by_span: &HashMap<(FileId, u32, u32), CallableId>,
    ) -> Self {
        let mut ix = VhdlUnits::default();
        for f in facts {
            let Some(unit) = f.vhdl.as_deref().filter(|_| f.language == "vhdl") else {
                continue;
            };
            ix.paths.insert(f.file, &f.path);
            ix.units.insert(f.file, unit);
            let subprograms: HashMap<u32, &cgg_core::VhdlSubprogram> =
                unit.subprograms.iter().map(|s| (s.byte, s)).collect();
            let block = |i: u32| {
                let i = i.checked_sub(1)?;
                unit.blocks.get(i as usize).copied()
            };
            for d in &f.definitions {
                let Some(&id) = by_span.get(&(f.file, d.start_byte, d.end_byte)) else {
                    continue;
                };
                let file = f.file;
                let (region, name) = d
                    .qualified_name
                    .rsplit_once('.')
                    .unwrap_or(("", &d.qualified_name));
                match d.attributes.first().map(String::as_str) {
                    Some("entity") => {
                        ix.entities.entry(name).or_default().push(Entity {
                            id,
                            file,
                            line: d.start_line,
                            byte: d.start_byte,
                        });
                    }
                    Some("architecture") => ix
                        .architectures
                        .entry(region)
                        .or_default()
                        .push(Architecture { id, file }),
                    Some("function" | "procedure") => {
                        let Some(sub) = subprograms.get(&d.start_byte) else {
                            continue;
                        };
                        let returns = sub.returns.as_deref();
                        ix.add_subprogram(
                            name,
                            Subprogram {
                                id,
                                file,
                                region,
                                params: &sub.params,
                                returns,
                                inside: block(sub.inside),
                            },
                        );
                    }
                    _ => {}
                }
            }
            for o in &unit.objects {
                ix.declare(&o.region, &o.name).objects.push(Object {
                    file: f.file,
                    ty: &o.ty,
                    source: o.source.as_deref(),
                    inside: block(o.inside),
                    private: o.private,
                });
            }
            for t in &unit.types {
                let i = ix.types.len() as u32;
                ix.types.push(TypeDecl {
                    file: f.file,
                    region: &t.region,
                    name: &t.name,
                    def: &t.def,
                });
                ix.declare(&t.region, &t.name).types.push(i);
                if let VhdlTypeDef::Enum(literals) = &t.def {
                    for l in literals.iter().filter(|l| !l.starts_with('\'')) {
                        ix.declare(&t.region, l).literals.push(i);
                    }
                }
            }
            ix.operators
                .extend(unit.operators.iter().map(String::as_str));
            ix.packages.extend(unit.packages.iter().map(String::as_str));
            for (package, name) in &unit.exports {
                ix.exports.entry(package).or_default().insert(name);
            }
            for (name, of) in &unit.instances {
                ix.instances.entry(name).or_insert(of);
            }
            for u in unit.uses.iter().filter(|u| !u.context.is_empty()) {
                ix.contexts.entry(&u.context).or_default().0.push(u);
            }
            for c in unit.contexts.iter().filter(|c| !c.context.is_empty()) {
                ix.contexts.entry(&c.context).or_default().1.push(c);
            }
            for (c, e) in &unit.configurations {
                ix.configurations.entry(c).or_default().insert(e);
            }
            for (c, e) in &unit.bindings {
                ix.bindings.entry(c).or_default().insert(e);
            }
        }
        for unit in ix.units.values() {
            for u in &unit.uses {
                if ix.packages.contains(u.package.as_str()) {
                    ix.libraries.insert(&u.library);
                }
            }
        }
        ix.name_packages(facts);
        for l in STANDARD_LIBRARIES {
            ix.libraries.remove(l);
        }
        ix.libraries.insert("work");
        ix.index_packages();
        ix.see(facts);
        ix.signatures = (0..ix.subprograms.len())
            .map(|i| ix.signature(&ix.subprograms[i]))
            .collect();
        ix.name_aliases();
        ix.index_packages();
        ix
    }

    fn add_subprogram(&mut self, name: &'a str, s: Subprogram<'a>) {
        if s.returns.is_some() && s.params.iter().all(|p| p.default) {
            self.without_arguments.insert(name);
        }
        let i = self.subprograms.len() as u32;
        self.declare(s.region, name).subprograms.push(i);
        self.subprograms.push(s);
    }

    fn declare(&mut self, region: &'a str, name: &'a str) -> &mut Declared<'a> {
        let all = self.names.entry(name).or_default();
        all.regions.entry(region).or_default()
    }

    pub(crate) fn declared(&self, region: &str, name: &str) -> Option<&Declared<'a>> {
        self.names.get(name)?.regions.get(region)
    }

    fn index_packages(&mut self) {
        for d in self.names.values_mut() {
            let regions = d.regions.keys().copied();
            d.packages = regions.filter(|r| self.packages.contains(r)).collect();
            d.packages.sort_unstable();
        }
    }

    /// `alias p is work.pkg;` names a package, not an object.
    fn name_packages(&mut self, facts: &'a [FileFacts]) {
        for unit in facts.iter().filter_map(|f| f.vhdl.as_deref()) {
            for o in &unit.objects {
                let Some(VhdlExpr::Name(parts)) = o.source.as_deref() else {
                    continue;
                };
                let [VhdlPart::Id(_), VhdlPart::Id(package)] = parts.as_slice() else {
                    continue;
                };
                if self.packages.contains(package.as_str())
                    && let Some(named) = self
                        .names
                        .get_mut(o.name.as_str())
                        .and_then(|m| m.regions.get_mut(o.region.as_str()))
                {
                    named.objects.retain(|n| n.source != o.source.as_deref());
                    self.instances.entry(&o.name).or_insert(package);
                }
            }
        }
    }

    /// Fill `visible` for every design unit.
    fn see(&mut self, facts: &'a [FileFacts]) {
        let mut package_files: HashMap<&str, BTreeSet<FileId>> = HashMap::new();
        for (f, u) in &self.units {
            // Declarations, not bodies.
            for (p, _) in &u.exports {
                package_files.entry(p).or_default().insert(*f);
            }
        }
        for f in facts {
            let Some(unit) = f.vhdl.as_deref().filter(|_| f.language == "vhdl") else {
                continue;
            };
            let mut scopes: BTreeSet<&str> = BTreeSet::new();
            let head = |r: &'a str| r.split('.').next().unwrap_or(r);
            scopes.extend(f.definitions.iter().map(|d| head(&d.qualified_name)));
            scopes.extend(unit.packages.iter().map(String::as_str));
            let clauses = unit.uses.iter().chain(&unit.contexts);
            scopes.extend(clauses.map(|u| u.scope.as_str()));
            // What a syntax error leaves of a design unit is in none (`""`)
            // or named by a process or subprogram of it, and has every
            // clause of the file.
            let mut units: BTreeSet<&str> =
                unit.packages.iter().map(String::as_str).collect();
            units.extend(
                f.definitions
                    .iter()
                    .filter(|d| {
                        d.attributes
                            .first()
                            .is_some_and(|a| a == "entity" || a == "architecture")
                    })
                    .map(|d| head(&d.qualified_name)),
            );
            scopes.insert("");
            for s in scopes {
                let whole = s.is_empty() || !s.contains('.') && !units.contains(s);
                let mut seen: Vec<Used<'a>> = Vec::new();
                for u in self.uses(f.file, s, whole, &package_files) {
                    if !seen.contains(&u) {
                        seen.push(u);
                    }
                }
                if !seen.is_empty() {
                    self.visible.insert((f.file, s), seen);
                }
            }
        }
    }

    /// The packages in use in `region` and in the regions around it.
    pub(crate) fn used<'u>(
        &'u self,
        file: FileId,
        region: &'u str,
    ) -> impl Iterator<Item = &'u Used<'a>> {
        outward(region)
            .filter_map(move |r| self.visible.get(&(file, r)))
            .flatten()
    }

    fn signature(&self, s: &Subprogram<'a>) -> Signature {
        let ty = |t: &str| self.find_type(s.file, s.region, t, 0);
        Signature {
            params: s.params.iter().map(|p| ty(&p.ty)).collect(),
            returns: s.returns.and_then(ty),
        }
    }

    /// Enter the aliases and instances of subprograms under their names.
    fn name_aliases(&mut self) {
        let mut files: Vec<(FileId, &'a VhdlFacts)> =
            self.units.iter().map(|(f, u)| (*f, *u)).collect();
        files.sort_by_key(|(f, _)| *f);
        for (file, unit) in files {
            for a in &unit.aliases {
                let inside = (a.inside > 0)
                    .then(|| unit.blocks.get(a.inside as usize - 1).copied())
                    .flatten();
                let at = Place {
                    file,
                    region: &a.region,
                    byte: inside.map_or(0, |b| b.0),
                };
                let (owner, name) = a.target.rsplit_once('.').unwrap_or(("", &a.target));
                let found = if owner.is_empty() {
                    self.lookup(&at, name)
                } else {
                    let owner = owner.rsplit('.').next().unwrap_or(owner);
                    match self.package(owner) {
                        Some(p) => self.lookup_in(&at, p, name),
                        None => continue,
                    }
                };
                let is = |have: Option<Ty>, want: &str| {
                    let want = self.find_type(file, &a.region, want, 0);
                    !matches!((have, want), (Some(a), Some(b)) if !self.same(a, b))
                };
                let targets: Vec<u32> = found
                    .subprograms
                    .iter()
                    .map(|c| c.of)
                    .filter(|of| {
                        let Some((params, returns)) = &a.signature else {
                            return true;
                        };
                        let have = &self.signatures[*of as usize];
                        let function = self.subprograms[*of as usize].returns.is_some();
                        have.params.len() == params.len()
                            && function == returns.is_some()
                            && have.params.iter().zip(params).all(|(h, w)| is(*h, w))
                            && returns.as_ref().is_none_or(|w| is(have.returns, w))
                    })
                    .collect();
                for of in targets {
                    let of = &self.subprograms[of as usize];
                    let alias = Subprogram {
                        id: of.id,
                        file,
                        region: &a.region,
                        params: of.params,
                        returns: of.returns,
                        inside,
                    };
                    // Its types are read where the subprogram is declared.
                    let signature = self.signature(of);
                    self.add_subprogram(&a.name, alias);
                    self.signatures.push(signature);
                }
            }
        }
    }

    /// Of `files`, those `here` can mean: itself, else the ones sharing the
    /// longest directory path with it.
    pub(crate) fn nearest(
        &self,
        here: FileId,
        files: BTreeSet<FileId>,
    ) -> BTreeSet<FileId> {
        if files.len() < 2 {
            return files;
        }
        if files.contains(&here) {
            return BTreeSet::from([here]);
        }
        let dirs = |f: &FileId| -> Vec<_> {
            self.paths
                .get(f)
                .and_then(|p| p.parent())
                .map(|p| p.components().collect())
                .unwrap_or_default()
        };
        let own = dirs(&here);
        let shared =
            |f: &FileId| dirs(f).iter().zip(&own).take_while(|(a, b)| a == b).count();
        let best = files.iter().map(shared).max();
        files
            .into_iter()
            .filter(|f| Some(shared(f)) == best)
            .collect()
    }

    fn entity(&self, here: FileId, name: &str, cap: usize) -> Found {
        let Some(all) = self.entities.get(name) else {
            return Found::Nothing;
        };
        if let [one] = all.as_slice() {
            return Found::One(one.id);
        }
        let files = self.nearest(here, all.iter().map(|e| e.file).collect());
        let ids = all.iter().filter(|e| files.contains(&e.file));
        several(ids.map(|e| e.id).collect(), cap)
    }

    /// The entity component `name` is an instance of.
    fn component(&self, here: FileId, name: &str, cap: usize) -> Found {
        let bound = self.bindings.get(name);
        let target = match bound {
            Some(b) if !b.contains(name) && b.len() == 1 => b.first().copied(),
            _ => None,
        };
        match self.entity(here, target.unwrap_or(name), cap) {
            // Which instance a configuration rebinds is the elaborator's.
            Found::One(id) if bound.is_some_and(|b| b.iter().any(|e| *e != name)) => {
                Found::Guess(vec![id], Uncertainty::Candidates)
            }
            found => found,
        }
    }

    /// The package `name` names: itself, or what it is an instance of.
    pub(crate) fn package(&self, name: &str) -> Option<&'a str> {
        if let Some(p) = self.packages.get(name) {
            return Some(p);
        }
        self.instances
            .get(name)
            .copied()
            .filter(|p| self.packages.contains(p))
    }

    /// The packages `name` may come from by a use clause.
    pub(crate) fn packages_with<'u>(
        &'u self,
        file: FileId,
        region: &'u str,
        name: &'u str,
    ) -> impl Iterator<Item = &'a str> + use<'a, 'u> {
        let declaring = self
            .names
            .get(name)
            .map(|d| d.packages.as_slice())
            .filter(|p| !p.is_empty())
            .unwrap_or_default();
        declaring.iter().copied().filter(move |d| {
            self.used(file, region).any(|u| {
                !u.standard && u.package == *d && u.name.is_none_or(|n| n == name)
            })
        })
    }

    /// The object `name` of `region`, seen from `file`.
    pub(crate) fn object_in(
        &self,
        file: FileId,
        region: &str,
        name: &str,
    ) -> Option<&Object<'a>> {
        self.choose(file, self.declared(region, name)?.objects.iter().collect())
    }

    /// The one of `all` that is nearest, if they do not differ.
    fn choose<'u>(
        &'u self,
        file: FileId,
        mut all: Vec<&'u Object<'a>>,
    ) -> Option<&'u Object<'a>> {
        if all.len() > 1 {
            let files = self.nearest(file, all.iter().map(|o| o.file).collect());
            all.retain(|o| files.contains(&o.file));
            let width = |o: &Object| o.inside.map_or(u32::MAX, |b| b.1 - b.0);
            let inner = all.iter().map(|o| width(o)).min();
            all.retain(|o| Some(width(o)) == inner);
        }
        let first = *all.first()?;
        let same = |o: &&Object| o.ty == first.ty && o.source == first.source;
        Some(if all.iter().all(same) {
            first
        } else {
            &UNKNOWN
        })
    }

    /// Add what `region`, `distance` regions out or a package seen from
    /// `outside`, declares under `name`; whether that ends the search.
    fn look<'u>(
        &'u self,
        at: &Place<'_>,
        region: &'u str,
        (distance, outside): (u32, bool),
        name: &str,
        out: &mut Lookup<'a, 'u>,
    ) -> bool {
        let seen = |file: FileId, inside: Option<(u32, u32)>| {
            inside.is_none_or(|(a, b)| file == at.file && a <= at.byte && at.byte < b)
        };
        let Some(declared) = self.declared(region, name) else {
            return false;
        };
        for i in &declared.subprograms {
            let s = &self.subprograms[*i as usize];
            if seen(s.file, s.inside) {
                let width = s.inside.map_or(u32::MAX, |(a, b)| b - a);
                out.subprograms.push(Candidate {
                    of: *i,
                    level: (distance, width),
                });
            }
        }
        for i in &declared.literals {
            let t = Ty::Tree(*i);
            if !out.literals.iter().any(|l| self.same(*l, t)) {
                out.literals.push(t);
            }
        }
        let objects: Vec<&Object> = declared
            .objects
            .iter()
            .filter(|o| seen(o.file, o.inside) && !(outside && o.private))
            .collect();
        let Some(o) = self.choose(at.file, objects) else {
            return false;
        };
        if out.subprograms.is_empty() && out.literals.is_empty() {
            out.object = Some((o, region));
        }
        true
    }

    /// What `name` can mean, by itself.
    pub(crate) fn lookup<'u>(&'u self, at: &Place<'u>, name: &str) -> Lookup<'a, 'u> {
        let mut out = Lookup::default();
        let mut distance = 0;
        for r in outward(at.region) {
            if self.look(at, r, (distance, false), name, &mut out) {
                return out;
            }
            distance += 1;
        }
        let mut used: Lookup<'a, 'u> = Lookup::default();
        let mut hidden = false;
        for p in self.packages_with(at.file, at.region, name) {
            // Seen above, private subprograms included.
            if outward(at.region).any(|r| r == p) {
                continue;
            }
            hidden |= self.look(at, p, (distance, true), name, &mut used);
        }
        if hidden {
            if out.is_empty() {
                out.object = used.object.or(Some((&UNKNOWN, "")));
            }
            return out;
        }
        used.subprograms.retain(|c| self.exported(c.of, name));
        out.subprograms.extend(used.subprograms);
        out.literals.extend(used.literals);
        out
    }

    /// What `name` is in `region`, a package or a protected type.
    pub(crate) fn lookup_in<'u>(
        &'u self,
        at: &Place<'_>,
        region: &str,
        name: &str,
    ) -> Lookup<'a, 'u> {
        let mut out = Lookup::default();
        let region = self
            .names
            .get(name)
            .and_then(|d| d.regions.get_key_value(region))
            .map(|(k, _)| *k);
        if let Some(region) = region {
            let outside = !outward(at.region).any(|r| r == region);
            self.look(at, region, (0, outside), name, &mut out);
            if outside {
                out.subprograms.retain(|c| self.exported(c.of, name));
            }
        }
        out
    }

    /// Whether subprogram `of`, called `name`, is seen outside its package.
    fn exported(&self, of: u32, name: &str) -> bool {
        self.exports
            .get(self.subprograms[of as usize].region)
            .is_none_or(|e| e.contains(name))
    }

    /// Which of `candidates` a call with `args` can be of. A function that
    /// needs none may have its result indexed (`f(3)`). The types of a
    /// lone candidate are compared only when the `standard` packages declare
    /// the name too.
    pub(crate) fn narrow(
        &self,
        at: &Place<'_>,
        candidates: &[Candidate],
        args: Option<&[VhdlArg]>,
        (function, standard): (bool, bool),
        depth: u32,
    ) -> Narrowed {
        let mut out = Narrowed::default();
        let args = args.unwrap_or(&[]);
        let named = args.iter().any(|a| a.formal.is_some());
        let passes = |s: &Subprogram| {
            let required = s.params.iter().filter(|p| !p.default).count();
            required <= args.len()
                && args.len() <= s.params.len()
                && args.iter().all(|a| {
                    a.formal.as_ref().is_none_or(|f| {
                        f.is_empty() || s.params.iter().any(|p| p.name == *f)
                    })
                })
        };
        let indexed = |s: &Subprogram| {
            function && !named && s.params.iter().all(|p| p.default) && !passes(s)
        };
        let sub = |c: &Candidate| &self.subprograms[c.of as usize];
        out.fits = candidates
            .iter()
            .filter(|c| {
                let s = sub(c);
                s.returns.is_some() == function && (passes(s) || indexed(s))
            })
            .copied()
            .collect();
        if out.fits.is_empty() {
            return out;
        }
        // A copy of a unit in another file is another unit.
        if out.fits.len() > 1 {
            let regions: BTreeSet<&str> =
                out.fits.iter().map(|c| sub(c).region).collect();
            for r in regions {
                let mine = |c: &Candidate| sub(c).region == r;
                let files: BTreeSet<FileId> = out
                    .fits
                    .iter()
                    .filter(|c| mine(c))
                    .map(|c| sub(c).file)
                    .collect();
                if files.len() > 1 {
                    let near = self.nearest(at.file, files);
                    // The caller's own unit is no guess.
                    out.copy |= !near.contains(&at.file);
                    out.fits.retain(|c| !mine(c) || near.contains(&sub(c).file));
                }
            }
        }
        if out.fits.len() == 1 && !standard {
            return out;
        }
        let types: Vec<Option<Vec<Ty>>> = args
            .iter()
            .map(|a| self.eval(at, &a.value, depth))
            .collect();
        let verdict = |c: &Candidate| -> Fit {
            let s = sub(c);
            if indexed(s) {
                return Fit::Maybe;
            }
            let signature = &self.signatures[c.of as usize];
            args.iter()
                .zip(&types)
                .enumerate()
                .map(|(i, (a, types))| {
                    let param = match a.formal.as_deref() {
                        Some(f) => s.params.iter().position(|p| p.name == f),
                        None => Some(i),
                    };
                    let to =
                        param.and_then(|p| signature.params.get(p).copied().flatten());
                    if let VhdlExpr::Aggregate(items) = &a.value {
                        return self.aggregate_fits(at, items, to, depth);
                    }
                    let Some(types) = types else {
                        return Fit::Maybe;
                    };
                    let fit = |t: &Ty| self.fits(*t, to);
                    types.iter().map(fit).max().unwrap_or(Fit::Maybe)
                })
                .min()
                .unwrap_or(Fit::Yes)
        };
        let mut kept: Vec<(Candidate, Fit)> = out
            .fits
            .iter()
            .map(|c| (*c, verdict(c)))
            .filter(|(_, f)| *f != Fit::No)
            .collect();
        if kept.is_empty() {
            out.none_fits = true;
            return out;
        }
        let hidden: Vec<bool> = kept
            .iter()
            .map(|(c, _)| {
                kept.iter()
                    .any(|(d, _)| d.level < c.level && self.homographs(d.of, c.of))
            })
            .collect();
        let mut hidden = hidden.into_iter();
        kept.retain(|_| !hidden.next().unwrap_or(false));
        out.sure = matches!(kept.as_slice(), [(_, Fit::Yes)]);
        out.fits = kept.into_iter().map(|(c, _)| c).collect();
        out
    }

    /// Whether two subprograms of a name have the same parameter types, so
    /// that the nearer one hides the other.
    fn homographs(&self, a: u32, b: u32) -> bool {
        let last = |p: &'a VhdlParam| p.ty.rsplit('.').next().unwrap_or(&p.ty);
        let (x, y) = (&self.subprograms[a as usize], &self.subprograms[b as usize]);
        let types = |i: u32| &self.signatures[i as usize].params;
        x.params.len() == y.params.len()
            && x.params
                .iter()
                .zip(y.params)
                .enumerate()
                .all(|(i, (p, q))| match (types(a)[i], types(b)[i]) {
                    (Some(s), Some(t)) => self.same(s, t),
                    _ => last(p) == last(q),
                })
    }

    /// What the use clauses of the region `scope` make visible, with those
    /// of the entity it is or of the package it is the body of, wherever
    /// that is declared; those of the `whole` file when `scope` is no unit.
    fn uses(
        &self,
        file: FileId,
        scope: &str,
        whole: bool,
        package_files: &HashMap<&str, BTreeSet<FileId>>,
    ) -> Vec<Used<'a>> {
        let mut files = vec![file];
        if let Some(es) = self.entities.get(scope) {
            let of: BTreeSet<FileId> = es.iter().map(|e| e.file).collect();
            files.extend(self.nearest(file, of));
        } else if let Some(of) = package_files.get(scope) {
            files.extend(self.nearest(file, of.clone()));
        }
        files.dedup();
        let mut out: Vec<Used<'a>> = Vec::new();
        for f in files {
            let Some(unit) = self.units.get(&f) else {
                continue;
            };
            let unit: &'a VhdlFacts = unit;
            let here = |u: &&VhdlUse| u.context.is_empty() && (whole || u.scope == scope);
            for u in unit.uses.iter().filter(here) {
                out.extend(self.clause(u));
            }
            for c in unit.contexts.iter().filter(here) {
                self.context(c, &mut out, 0);
            }
        }
        out
    }

    fn clause(&self, u: &'a VhdlUse) -> Option<Used<'a>> {
        let standard = STANDARD_LIBRARIES.contains(&u.library.as_str());
        Some(Used {
            package: if standard {
                &u.package
            } else {
                self.package(&u.package)?
            },
            name: u.name.as_deref(),
            standard,
        })
    }

    /// The use clauses of the context `c` refers to. One that is not in the
    /// tree may use any standard package.
    fn context(&self, c: &VhdlUse, out: &mut Vec<Used<'a>>, depth: u32) {
        let Some((uses, contexts)) = self
            .contexts
            .get(c.package.as_str())
            .filter(|_| !STANDARD_LIBRARIES.contains(&c.library.as_str()))
        else {
            out.push(Used {
                package: "",
                name: None,
                standard: true,
            });
            return;
        };
        out.extend(uses.iter().filter_map(|u| self.clause(u)));
        if depth < 8 {
            contexts
                .iter()
                .for_each(|c| self.context(c, out, depth + 1));
        }
    }

    /// The subprogram a call of `name` is of. `receiver` is what is written
    /// before the name; `standard` says that the standard packages declare
    /// the name too.
    fn call(
        &self,
        at: &Place<'_>,
        receiver: &[VhdlPart],
        name: &str,
        args: &[VhdlArg],
        (function, standard): (bool, bool),
        cap: usize,
    ) -> Found {
        let mut by_name = false;
        let found = match receiver {
            [] => self.lookup(at, name),
            [VhdlPart::Id(first), ..] => {
                if STANDARD_LIBRARIES.contains(&first.as_str()) {
                    return Found::Nothing;
                }
                let path = plain_path(receiver);
                let package = path
                    .as_deref()
                    .and_then(|p| self.package(p.rsplit('.').next().unwrap_or(p)));
                let own = self.lookup(at, first);
                match package {
                    Some(p) if own.is_empty() => self.lookup_in(at, p, name),
                    // `queue.push(x)`: a method of the object's protected
                    // type.
                    _ => match self.value_type(at, receiver) {
                        Some(t) => match self.protected(t) {
                            Some(region) => self.lookup_in(at, &region, name),
                            None => return Found::Nothing,
                        },
                        None => {
                            let Some((o, _)) = own.object.filter(|_| receiver.len() == 1)
                            else {
                                return Found::Nothing;
                            };
                            by_name = true;
                            self.methods_named(o.ty, name)
                        }
                    },
                }
            }
            _ => return Found::Nothing,
        };
        // An enumeration literal is told from a function by the context.
        if args.is_empty() && function && !found.literals.is_empty() {
            return Found::Nothing;
        }
        let kept =
            self.narrow(at, &found.subprograms, Some(args), (function, standard), 0);
        if kept.none_fits && standard {
            return Found::Nothing;
        }
        let id = |c: &Candidate| self.subprograms[c.of as usize].id;
        // Two use clauses that name one thing each hide both.
        let clash = receiver.is_empty()
            && function
            && kept
                .fits
                .iter()
                .all(|c| c.level.0 as usize == outward(at.region).count())
            && self.beside_standard(at, name);
        match kept.fits.as_slice() {
            [] => Found::Nothing,
            [c] if clash => Found::Guess(vec![id(c)], Uncertainty::Candidates),
            [c] if by_name => Found::Guess(vec![id(c)], Uncertainty::NameOnly),
            [c] if !kept.copy && (kept.sure || !standard) => Found::One(id(c)),
            many => {
                let mut ids: Vec<CallableId> = many.iter().map(id).collect();
                ids.sort_unstable();
                ids.dedup();
                match ids.as_slice() {
                    // One subprogram under two names.
                    [one] if many.len() > 1 && !kept.copy && !standard && !by_name => {
                        Found::One(*one)
                    }
                    _ => several(ids, cap),
                }
            }
        }
    }

    /// The methods `name` of every protected type called `ty`, one cgg does
    /// not find where the object is declared.
    fn methods_named(&self, ty: &str, name: &str) -> Lookup<'a, '_> {
        let ty = ty.rsplit('.').next().unwrap_or(ty);
        let mut subprograms: Vec<Candidate> = self
            .types
            .iter()
            .filter(|t| t.name == ty && *t.def == VhdlTypeDef::Protected)
            .filter_map(|t| self.declared(&format!("{}.{ty}", t.region), name))
            .flat_map(|d| &d.subprograms)
            .map(|of| Candidate {
                of: *of,
                level: (0, 0),
            })
            .collect();
        subprograms.sort_unstable_by_key(|c| c.of);
        subprograms.dedup_by_key(|c| c.of);
        Lookup {
            subprograms,
            ..Lookup::default()
        }
    }

    /// The function a name without an argument list calls: `zero`,
    /// `work.p.zero`, `queue.pop`, or `f` of `f.field`.
    fn bare(&self, at: &Place<'_>, name: &[VhdlPart], cap: usize) -> Found {
        let plain = name.iter().all(|p| matches!(p, VhdlPart::Id(_)));
        let shortest = if plain { 1 } else { name.len() };
        for k in (shortest..=name.len()).rev() {
            let Some((VhdlPart::Id(last), receiver)) = name[..k].split_last() else {
                continue;
            };
            if !self.without_arguments.contains(last.as_str()) {
                continue;
            }
            let standard = crate::vhdl_types::standard_function(last).is_some();
            match self.call(at, receiver, last, &[], (true, standard), cap) {
                Found::Nothing => {}
                found => return found,
            }
        }
        Found::Nothing
    }

    /// The resolution function of a subtype of `ty`: it returns that type.
    fn resolution(
        &self,
        at: &Place<'_>,
        name: &[VhdlPart],
        (ty, levels): (&str, u32),
        cap: usize,
    ) -> Found {
        let found = match name {
            [VhdlPart::Id(n)] => self.lookup(at, n),
            [.., VhdlPart::Id(p), VhdlPart::Id(n)] => match self.package(p) {
                Some(p) => self.lookup_in(at, p, n),
                None => return Found::Nothing,
            },
            _ => return Found::Nothing,
        };
        let mut of = self.find_type(at.file, at.region, ty, 0);
        for _ in 0..levels {
            of = of.and_then(|t| self.element(t, 1));
        }
        let fits: Vec<CallableId> = found
            .subprograms
            .iter()
            .filter(|c| self.subprograms[c.of as usize].params.len() == 1)
            .filter(|c| {
                let returns = self.signatures[c.of as usize].returns;
                !matches!((returns, of), (Some(a), Some(b)) if !self.same(a, b))
            })
            .map(|c| self.subprograms[c.of as usize].id)
            .collect();
        match fits.as_slice() {
            [] => Found::Nothing,
            [one] => Found::One(*one),
            _ => several(fits, cap),
        }
    }
}

/// The definition around each byte of a file, found without a scan.
struct Enclosing<'f> {
    /// By start, the outer one first, with the index of the one around it.
    spans: Vec<(&'f cgg_core::DefRecord, Option<usize>)>,
}

impl<'f> Enclosing<'f> {
    fn new(facts: &'f FileFacts) -> Self {
        let mut defs: Vec<&cgg_core::DefRecord> = facts.definitions.iter().collect();
        defs.sort_by_key(|d| (d.start_byte, std::cmp::Reverse(d.end_byte)));
        let mut spans: Vec<(&cgg_core::DefRecord, Option<usize>)> = Vec::new();
        for d in defs {
            let mut around = spans.len().checked_sub(1);
            while let Some(i) = around.filter(|i| spans[*i].0.end_byte <= d.start_byte) {
                around = spans[i].1;
            }
            spans.push((d, around));
        }
        Self { spans }
    }

    fn at(&self, byte: u32) -> Option<&'f cgg_core::DefRecord> {
        let after = self.spans.partition_point(|(d, _)| d.start_byte <= byte);
        let mut i = after.checked_sub(1);
        while let Some(at) = i {
            let (d, around) = self.spans[at];
            if byte < d.end_byte {
                return Some(d);
            }
            i = around;
        }
        None
    }
}

/// Draw the edges of one VHDL file.
pub(crate) fn resolve_file(
    facts: &FileFacts,
    ix: &VhdlUnits<'_>,
    verilog: &crate::verilog::VerilogUnits<'_>,
    by_span: &HashMap<(FileId, u32, u32), CallableId>,
    fanout_cap: usize,
) -> CrossFileOutput {
    let mut out = CrossFileOutput::default();
    let Some(unit) = facts.vhdl.as_deref() else {
        return out;
    };
    let edge = |src, dst, line, byte, confidence, uncertain| CallEdge {
        src,
        dst,
        site_line: line,
        site_byte: byte,
        confidence,
        via: Via::Direct,
        resolver: ResolverId::new("vhdl"),
        weight: 1,
        uncertain,
        removed: false,
    };
    for d in &facts.definitions {
        let Some((all, e)) = ix.entities.get(d.qualified_name.as_str()).and_then(|es| {
            let e = es
                .iter()
                .find(|e| e.file == facts.file && e.byte == d.start_byte)?;
            Some((es, e))
        }) else {
            continue;
        };
        let files: BTreeSet<FileId> = all.iter().map(|e| e.file).collect();
        let mine: Vec<&Architecture> = ix
            .architectures
            .get(d.qualified_name.as_str())
            .into_iter()
            .flatten()
            .filter(|a| ix.nearest(a.file, files.clone()).contains(&facts.file))
            .collect();
        let certain = mine.len() == 1 && files.len() == 1;
        for a in &mine {
            let (c, why) = if certain {
                (Confidence::High, None)
            } else {
                (Confidence::Medium, Some(Uncertainty::Candidates))
            };
            out.edges.push(edge(e.id, a.id, e.line, e.byte, c, why));
        }
    }
    let sites: HashMap<u32, VhdlSite> = unit.sites.iter().copied().collect();
    let calls: HashMap<u32, &cgg_core::VhdlCall> =
        unit.calls.iter().map(|c| (c.byte, c)).collect();
    let around = Enclosing::new(facts);
    let caller = |byte: u32| match around.at(byte) {
        Some(d) => (
            by_span
                .get(&(facts.file, d.start_byte, d.end_byte))
                .copied(),
            d.qualified_name.as_str(),
        ),
        // The module scope, when the run has one.
        None => (
            enclosing_callable_id(by_span, facts, byte),
            // The innermost of nested packages.
            unit.package_spans
                .iter()
                .filter(|(a, b, _)| *a <= byte && byte < *b)
                .min_by_key(|(a, b, _)| b - a)
                .map_or("", |(_, _, name)| name),
        ),
    };
    // Each edge a site makes, or the binding of a site no callable holds:
    // a package constant's initial value.
    let mut bind = |src: Option<CallableId>,
                    (line, byte, name): (u32, u32, &str),
                    targets: Vec<CallableId>,
                    confidence,
                    uncertain| match src {
        Some(src) => out.edges.extend(
            targets
                .into_iter()
                .map(|t| edge(src, t, line, byte, confidence, uncertain)),
        ),
        None => out.top_level.push(crate::factories::TopLevelBinding {
            file: facts.file,
            site_byte: byte,
            site_line: line,
            name: name.to_string(),
            targets,
            confidence,
            bound: true,
            exclusive: false,
        }),
    };
    for b in &unit.bare {
        let Some(VhdlPart::Id(name)) = b.name.last() else {
            continue;
        };
        if b.resolves.is_none()
            && !b.name.iter().any(
                |p| matches!(p, VhdlPart::Id(n) if ix.without_arguments.contains(n.as_str())),
            )
        {
            continue;
        }
        let (src, region) = caller(b.byte);
        let at = Place {
            file: facts.file,
            region,
            byte: b.byte,
        };
        let found = match &b.resolves {
            Some((ty, levels)) => ix.resolution(&at, &b.name, (ty, *levels), fanout_cap),
            None => ix.bare(&at, &b.name, fanout_cap),
        };
        let site = (b.line, b.byte, name.as_str());
        match found {
            Found::One(id) => bind(src, site, vec![id], Confidence::High, None),
            Found::Guess(ids, why) => bind(src, site, ids, Confidence::Medium, Some(why)),
            Found::Refused(_) | Found::Nothing => {}
        }
    }
    for r in &facts.references {
        let (src, region) = caller(r.site_byte);
        let library = r.receiver_hint.split('.').next().unwrap_or("");
        let outside = STANDARD_LIBRARIES.contains(&library);
        let site = sites.get(&r.site_byte).copied();
        let mut found = match site {
            _ if outside => Found::Nothing,
            Some(VhdlSite::Entity) => ix.entity(facts.file, &r.name, fanout_cap),
            Some(VhdlSite::Component) => ix.component(facts.file, &r.name, fanout_cap),
            Some(VhdlSite::Configuration) => match ix.configurations.get(r.name.as_str())
            {
                Some(es) if es.len() == 1 => es
                    .first()
                    .map_or(Found::Nothing, |e| ix.entity(facts.file, e, fanout_cap)),
                _ => Found::Nothing,
            },
            None
            | Some(
                VhdlSite::Procedure
                | VhdlSite::Predefined
                | VhdlSite::PredefinedProcedure
                | VhdlSite::ProcedureOrComponent,
            ) => {
                let at = Place {
                    file: facts.file,
                    region,
                    byte: r.site_byte,
                };
                let call = calls.get(&r.site_byte);
                let written: Vec<VhdlPart>;
                let receiver = match call {
                    Some(c) if !c.receiver.is_empty() => c.receiver.as_slice(),
                    _ => {
                        written = r
                            .receiver_hint
                            .split('.')
                            .filter(|p| !p.is_empty())
                            .map(|p| VhdlPart::Id(p.to_string()))
                            .collect();
                        &written
                    }
                };
                let unread: Vec<VhdlArg>;
                let args = match call {
                    Some(c) if !c.args.is_empty() => c.args.as_slice(),
                    _ => {
                        let n = r.arity.unwrap_or(0) as usize;
                        unread = vec![VhdlArg::default(); n];
                        &unread
                    }
                };
                let function = matches!(site, None | Some(VhdlSite::Predefined));
                let standard = matches!(
                    site,
                    Some(VhdlSite::Predefined | VhdlSite::PredefinedProcedure)
                );
                ix.call(
                    &at,
                    receiver,
                    &r.name,
                    args,
                    (function, standard),
                    fanout_cap,
                )
            }
        };
        if matches!(found, Found::Nothing)
            && site == Some(VhdlSite::ProcedureOrComponent)
            && r.receiver_hint.is_empty()
        {
            found = ix.component(facts.file, &r.name, fanout_cap);
        }
        // A component of a Verilog module.
        if matches!(found, Found::Nothing) && site == Some(VhdlSite::Component) {
            let modules = verilog.component(&facts.path, &r.name);
            found = match modules.as_slice() {
                [] => Found::Nothing,
                [one] if verilog.copies(&r.name) == 1 => Found::One(*one),
                _ => several(modules, fanout_cap),
            };
        }
        // A library nothing shows to be this tree's may be a vendor's.
        if let Found::One(id) = found
            && matches!(site, Some(VhdlSite::Entity | VhdlSite::Configuration))
            && !library.is_empty()
            && !ix.libraries.contains(library)
        {
            found = Found::Guess(vec![id], Uncertainty::NameOnly);
        }
        let mut refuse = |reason| {
            out.unresolved.push(AuditUnresolvedCall::new(
                src,
                facts.file,
                r.site_line,
                r.site_byte,
                r.name.clone(),
                r.receiver_hint.clone(),
                // A package constant's initial value has no caller.
                match src {
                    None => UnresolvedReason::NoEnclosingCallable,
                    Some(_) => reason,
                },
            ));
        };
        let (targets, confidence, uncertain) = match found {
            Found::One(id) => (vec![id], Confidence::High, None),
            Found::Guess(ids, why) => (ids, Confidence::Medium, Some(why)),
            Found::Nothing if outside && !r.paren_less => {
                refuse(UnresolvedReason::ExternalModule {
                    module: library.to_string(),
                });
                continue;
            }
            Found::Refused(why) => {
                refuse(why);
                continue;
            }
            Found::Nothing => continue,
        };
        bind(
            src,
            (r.site_line, r.site_byte, r.name.as_str()),
            targets,
            confidence,
            uncertain,
        );
    }
    out
}
