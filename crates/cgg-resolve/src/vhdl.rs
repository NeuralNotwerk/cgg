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
//!   the packages' subprograms: `f(x)` is then an element of it. Overloads
//!   are narrowed by argument count and formal names; what is left is
//!   bound at `medium`.
//! - `ieee` and `std` are outside the tree, whatever the tree declares.
//! - A unit several files declare (a testbench copy, an alternative
//!   implementation) is the nearest one, at `medium`; which of several as
//!   near is built is the project file's, so each is reached.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use cgg_core::audit::{AuditUnresolvedCall, UnresolvedReason};
use cgg_core::graph::{CallEdge, Confidence, Uncertainty, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_core::{FileFacts, RefRecord, VhdlFacts, VhdlSite, VhdlUse};

use crate::cross_file::{CrossFileOutput, enclosing_callable_id};

/// Libraries every tool supplies, never this tree's.
const STANDARD_LIBRARIES: &[&str] = &["ieee", "std"];

struct Subprogram {
    id: CallableId,
    file: FileId,
    /// Name and whether it has a default.
    params: Vec<(String, bool)>,
    /// Declared in a protected type: reached through an object of it.
    method: bool,
}

impl Subprogram {
    /// Whether a call with `r`'s arguments can be of this subprogram. A
    /// function that needs none may have its result indexed (`f(3)`).
    fn accepts(&self, r: &RefRecord) -> bool {
        let required = self.params.iter().filter(|(_, d)| !d).count();
        let n = r.arity.unwrap_or(0) as usize;
        let named = r
            .kwargs
            .iter()
            .all(|k| self.params.iter().any(|(p, _)| p == k));
        named && required <= n && n <= self.params.len()
            || required == 0 && r.paren_less && r.kwargs.is_empty()
    }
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
    /// By region, then name.
    subprograms: HashMap<&'a str, HashMap<&'a str, Vec<Subprogram>>>,
    /// Region → what it declares that is no subprogram, with its type.
    objects: HashMap<&'a str, HashMap<&'a str, &'a str>>,
    packages: HashSet<&'a str>,
    /// Packages whose declaration is in the tree, and what it lists.
    exports: HashMap<&'a str, HashSet<&'a str>>,
    instances: HashMap<&'a str, &'a str>,
    /// Context name → its use clauses.
    contexts: HashMap<&'a str, Vec<&'a VhdlUse>>,
    configurations: HashMap<&'a str, BTreeSet<&'a str>>,
    /// Component → the entities configurations bind it to.
    bindings: HashMap<&'a str, BTreeSet<&'a str>>,
    /// Libraries the tree's own packages are used through.
    libraries: HashSet<&'a str>,
}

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
            let params: HashMap<u32, &Vec<(String, bool)>> =
                unit.params.iter().map(|(b, p)| (*b, p)).collect();
            let types: HashSet<(&str, &str)> = unit
                .objects
                .iter()
                .map(|(r, n, _)| (r.as_str(), n.as_str()))
                .collect();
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
                        // `p.t_q.push` with a type `t_q` in `p`.
                        let method =
                            region.rsplit_once('.').is_some_and(|k| types.contains(&k));
                        ix.subprograms
                            .entry(region)
                            .or_default()
                            .entry(name)
                            .or_default()
                            .push(Subprogram {
                                id,
                                file,
                                params: params
                                    .get(&d.start_byte)
                                    .map(|p| (*p).clone())
                                    .unwrap_or_default(),
                                method,
                            });
                    }
                    _ => {}
                }
            }
            for (region, name, ty) in &unit.objects {
                ix.objects
                    .entry(region)
                    .or_default()
                    .entry(name)
                    .or_insert(ty);
            }
            ix.packages.extend(unit.packages.iter().map(String::as_str));
            for (package, name) in &unit.exports {
                ix.exports.entry(package).or_default().insert(name);
            }
            for (name, of) in &unit.instances {
                ix.instances.entry(name).or_insert(of);
            }
            for u in unit.uses.iter().filter(|u| !u.context.is_empty()) {
                ix.contexts.entry(&u.context).or_default().push(u);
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
        for l in STANDARD_LIBRARIES {
            ix.libraries.remove(l);
        }
        ix.libraries.insert("work");
        ix
    }

    /// Of `files`, those `here` can mean: itself, else the ones sharing the
    /// longest directory path with it.
    fn nearest(&self, here: FileId, files: BTreeSet<FileId>) -> BTreeSet<FileId> {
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

    /// The subprograms `cands` a call can be of, narrowed to one file per
    /// region and by the arguments.
    fn pick(
        &self,
        here: FileId,
        cands: Vec<&Subprogram>,
        r: &RefRecord,
        cap: usize,
    ) -> Found {
        let fits: Vec<&Subprogram> = cands.into_iter().filter(|c| c.accepts(r)).collect();
        match fits.as_slice() {
            [] => Found::Nothing,
            [one] => Found::One(one.id),
            many => {
                let files = self.nearest(here, many.iter().map(|c| c.file).collect());
                let near = many.iter().filter(|c| files.contains(&c.file));
                several(near.map(|c| c.id).collect(), cap)
            }
        }
    }

    /// The package `name` names: itself, or what it is an instance of.
    fn package(&self, name: &'a str) -> Option<&'a str> {
        if self.packages.contains(name) {
            return Some(name);
        }
        self.instances
            .get(name)
            .copied()
            .filter(|p| self.packages.contains(p))
    }

    /// `f` of package `package`, seen from outside it.
    fn exported(&self, package: &str, name: &str) -> &[Subprogram] {
        if self.exports.get(package).is_some_and(|e| !e.contains(name)) {
            return &[];
        }
        self.subprograms
            .get(package)
            .and_then(|m| m.get(name))
            .map_or(&[], Vec::as_slice)
    }

    /// The use clauses in force in `file`, with those of the entity the
    /// architecture `region` belongs to and of the package it is the body
    /// of.
    fn uses(&self, file: FileId, region: &str) -> Vec<&'a VhdlUse> {
        let mut files = vec![file];
        let head = region.split('.').next().unwrap_or(region);
        if let Some(es) = self.entities.get(head) {
            let of: BTreeSet<FileId> = es.iter().map(|e| e.file).collect();
            files.extend(self.nearest(file, of));
        } else if self.packages.contains(head) {
            let of: BTreeSet<FileId> = self
                .units
                .iter()
                .filter(|(_, u)| u.packages.iter().any(|p| p == head))
                .map(|(f, _)| *f)
                .collect();
            files.extend(of);
        }
        files.dedup();
        let mut out: Vec<&'a VhdlUse> = Vec::new();
        for f in files {
            let Some(unit) = self.units.get(&f) else {
                continue;
            };
            let unit: &'a VhdlFacts = unit;
            out.extend(unit.uses.iter().filter(|u| u.context.is_empty()));
            for (lib, ctx) in &unit.contexts {
                if !STANDARD_LIBRARIES.contains(&lib.as_str())
                    && let Some(uses) = self.contexts.get(ctx.as_str())
                {
                    out.extend(uses);
                }
            }
        }
        out
    }

    fn call(
        &self,
        here: FileId,
        region: &str,
        r: &RefRecord,
        uses: &[&'a VhdlUse],
        cap: usize,
    ) -> Found {
        let name = r.name.as_str();
        let outward = || {
            std::iter::successors(Some(region), |r| r.rsplit_once('.').map(|(p, _)| p))
        };
        let recv = r.receiver_hint.as_str();
        if !recv.is_empty() {
            let segs: Vec<&str> = recv.split('.').collect();
            if STANDARD_LIBRARIES.contains(&segs[0]) {
                return Found::Nothing;
            }
            let last = segs[segs.len() - 1];
            // `queue.push(x)`: a method of the object's protected type.
            if let [object] = segs.as_slice()
                && let Some(ty) = outward()
                    .chain(uses.iter().map(|u| u.package.as_str()))
                    .find_map(|r| self.objects.get(r)?.get(object))
            {
                let methods: Vec<&Subprogram> = self
                    .subprograms
                    .iter()
                    .filter(|(r, _)| r.rsplit_once('.').is_some_and(|(_, t)| t == *ty))
                    .filter_map(|(_, m)| m.get(name))
                    .flatten()
                    .filter(|s| s.method)
                    .collect();
                return self.pick(here, methods, r, cap);
            }
            let Some(package) = self
                .packages
                .get(last)
                .copied()
                .or_else(|| self.instances.get(last).copied())
                .and_then(|p| self.package(p))
            else {
                return Found::Nothing;
            };
            // Inside the package itself its private subprograms are seen too.
            let own = outward().any(|r| r == package);
            let cands = if own {
                self.subprograms
                    .get(package)
                    .and_then(|m| m.get(name))
                    .map_or(&[][..], Vec::as_slice)
            } else {
                self.exported(package, name)
            };
            return self.pick(here, cands.iter().collect(), r, cap);
        }
        for at in outward() {
            // A copy of the unit in another file is another unit.
            let own: Vec<&Subprogram> = self
                .subprograms
                .get(at)
                .and_then(|m| m.get(name))
                .into_iter()
                .flatten()
                .collect();
            if own.iter().any(|s| s.accepts(r)) {
                return self.pick(here, own, r, cap);
            }
            if self.objects.get(at).is_some_and(|o| o.contains_key(name)) {
                return Found::Nothing;
            }
        }
        let mut packages: Vec<&str> = Vec::new();
        for u in uses {
            if STANDARD_LIBRARIES.contains(&u.library.as_str())
                || u.name.as_deref().is_some_and(|n| n != name)
            {
                continue;
            }
            if let Some(p) = self.package(&u.package)
                && !packages.contains(&p)
            {
                packages.push(p);
            }
        }
        if packages
            .iter()
            .any(|p| self.objects.get(p).is_some_and(|o| o.contains_key(name)))
        {
            return Found::Nothing;
        }
        let mut ids: Vec<CallableId> = Vec::new();
        let (mut guess, mut refused) = (false, None);
        for p in packages {
            match self.pick(here, self.exported(p, name).iter().collect(), r, cap) {
                Found::One(id) => ids.push(id),
                Found::Guess(v, _) => {
                    ids.extend(v);
                    guess = true;
                }
                Found::Refused(why) => refused = Some(why),
                Found::Nothing => {}
            }
        }
        if let Some(why) = refused {
            return Found::Refused(why);
        }
        match (ids.as_slice(), guess) {
            ([], _) => Found::Nothing,
            ([one], false) => Found::One(*one),
            _ => several(ids, cap),
        }
    }
}

/// Draw the edges of one VHDL file.
pub(crate) fn resolve_file(
    facts: &FileFacts,
    ix: &VhdlUnits<'_>,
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
    let regions: HashMap<(u32, u32), &str> = facts
        .definitions
        .iter()
        .map(|d| ((d.start_byte, d.end_byte), d.qualified_name.as_str()))
        .collect();
    let mut uses_of: HashMap<&str, Vec<&VhdlUse>> = HashMap::new();
    for r in &facts.references {
        let src = enclosing_callable_id(by_span, facts, r.site_byte);
        let region = facts
            .definitions
            .iter()
            .filter(|d| d.start_byte <= r.site_byte && r.site_byte < d.end_byte)
            .min_by_key(|d| d.end_byte - d.start_byte)
            .and_then(|d| regions.get(&(d.start_byte, d.end_byte)).copied())
            .unwrap_or("");
        let library = r.receiver_hint.split('.').next().unwrap_or("");
        let outside = STANDARD_LIBRARIES.contains(&library);
        let site = sites.get(&r.site_byte).copied();
        let head = region.split('.').next().unwrap_or("");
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
                | VhdlSite::ProcedureOrComponent,
            ) => {
                let uses = uses_of
                    .entry(head)
                    .or_insert_with(|| ix.uses(facts.file, head));
                ix.call(facts.file, region, r, uses, fanout_cap)
            }
        };
        if matches!(found, Found::Nothing)
            && site == Some(VhdlSite::ProcedureOrComponent)
            && r.receiver_hint.is_empty()
        {
            found = ix.component(facts.file, &r.name, fanout_cap);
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
            // A predefined name (`to_string`) the tree overloads.
            Found::One(id) if site == Some(VhdlSite::Predefined) => {
                (vec![id], Confidence::Medium, Some(Uncertainty::Candidates))
            }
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
        match src {
            Some(src) => {
                out.edges.extend(targets.into_iter().map(|t| {
                    edge(src, t, r.site_line, r.site_byte, confidence, uncertain)
                }))
            }
            // A package constant's initial value: no caller.
            None => out.top_level.push(crate::factories::TopLevelBinding {
                file: facts.file,
                site_byte: r.site_byte,
                site_line: r.site_line,
                name: r.name.clone(),
                targets,
                confidence,
                bound: true,
                exclusive: false,
            }),
        }
    }
    out
}
