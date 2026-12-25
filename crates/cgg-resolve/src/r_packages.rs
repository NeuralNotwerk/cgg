//! R packages: which function of a package a call names.
//!
//! A package loads every file of its `R/` directory into one namespace, so
//! a bare `f()` in one file is the `f` of any other, before anything the
//! package imports. A file of `tests/` runs with that namespace around it:
//! it sees its own functions, those of the `helper*.R` and `setup*.R`
//! files beside it, then the package's. `pkg::f()` and `pkg:::f()` name a
//! package outright. The answer goes on the reference
//! ([`FileFacts::ns_calls`]); a call it says nothing about keeps its
//! ordinary reading.
//!
//! Three more readings go the same way. A call through a receiver
//! (`self$m()`, `C$new()`, `x$m()`) names a function a class or an object
//! holds ([`Classes`]), never a free one of the name. `UseMethod("g")` and
//! `standardGeneric("g")` run a method of `g`, which one the argument's
//! class decides: an uncertain call of each. And a name for another
//! function (`g <- f`) stands for it.

use std::collections::{HashMap, HashSet};

use cgg_core::stdlib::{R_CLASS_HOOKS, R_S3_GENERICS};
use cgg_core::{
    DefRecord, DefVariant, FileFacts, NsCall, RClassKind, RDispatchKind, RefRecord,
    graph::Graph, ids::FileId, r_s4_generic,
};

/// How many names for one another, or classes above one another, are
/// followed.
const MAX_STEPS: usize = 32;

/// A function assigned at a file's own level.
#[derive(Clone)]
struct Assigned {
    /// The file's place in the package's load order, and the byte.
    at: (u32, u32),
    /// Under an `if`.
    conditional: bool,
    def: (FileId, u32),
}

type Functions<'a> = HashMap<(&'a str, &'a str), Vec<Assigned>>;

/// The definitions a name has once `functions` are all loaded: the last
/// one, and each later one that depends on a condition. Doubtful when
/// every one does: another package's function may answer.
fn in_force(functions: Option<&Vec<Assigned>>) -> (Vec<(FileId, u32)>, bool) {
    let Some(all) = functions else {
        return (Vec::new(), false);
    };
    let last = all.iter().filter(|a| !a.conditional).map(|a| a.at).max();
    let defs = all
        .iter()
        .filter(|a| last.is_none_or(|l| a.at >= l))
        .map(|a| a.def)
        .collect();
    (defs, last.is_none())
}

/// The directory of a test file.
fn dir_of(f: &FileFacts) -> &str {
    f.path.parent().and_then(|p| p.to_str()).unwrap_or("")
}

/// Whether testthat sources the file before the tests beside it.
fn is_helper(f: &FileFacts) -> bool {
    f.path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("helper") || n.starts_with("setup"))
}

/// The package root of an R file; files in none share `""`.
fn root_of(f: &FileFacts) -> &str {
    f.r_package.as_ref().map_or("", |p| p.root.as_str())
}

fn is_member(d: &DefRecord) -> bool {
    d.variant == DefVariant::InherentMethod
}

fn holds(d: &DefRecord, site: u32) -> bool {
    d.start_byte <= site && site < d.end_byte
}

/// The classes and objects of the tree that hold functions.
struct Classes<'a> {
    facts: &'a [FileFacts],
    /// By name: the file's index and the record's in it.
    by_name: HashMap<&'a str, Vec<(usize, usize)>>,
    /// By name, the functions classes hold (an object of no class is
    /// reached through its own name only).
    members: HashMap<&'a str, Vec<(usize, u32)>>,
}

impl<'a> Classes<'a> {
    fn build(facts: &'a [FileFacts]) -> Self {
        let mut out = Classes {
            facts,
            by_name: HashMap::new(),
            members: HashMap::new(),
        };
        for (fi, f) in facts.iter().enumerate() {
            let Some(r) = &f.r else { continue };
            for (ci, c) in r.classes.iter().enumerate() {
                out.by_name.entry(&c.name).or_default().push((fi, ci));
                if c.kind != RClassKind::Object {
                    for (name, at) in &c.members {
                        out.members.entry(name).or_default().push((fi, *at));
                    }
                }
            }
        }
        out
    }

    fn at(&self, (fi, ci): (usize, usize)) -> &'a cgg_core::RClass {
        let r = self.facts[fi].r.as_ref().expect("indexed above");
        &r.classes[ci]
    }

    /// The records of the class `name` means in file `fi`: that file's, else
    /// its package's, else any others' (and then in doubt).
    fn named(&self, fi: usize, name: &str) -> (Vec<(usize, usize)>, bool) {
        let name = name.rsplit(':').next().unwrap_or(name);
        let Some(all) = self.by_name.get(name) else {
            return (Vec::new(), false);
        };
        let of = |keep: &dyn Fn(usize) -> bool| -> Vec<(usize, usize)> {
            all.iter().copied().filter(|(f, _)| keep(*f)).collect()
        };
        let own = of(&|f| f == fi);
        if !own.is_empty() {
            return (own, false);
        }
        let root = root_of(&self.facts[fi]);
        let near = of(&|f| !root.is_empty() && root_of(&self.facts[f]) == root);
        if !near.is_empty() {
            return (near, false);
        }
        (all.clone(), true)
    }

    /// The function `name` of a class, or of the nearest class it inherits
    /// that has one (`above`: skipping the class itself), and whether which
    /// class is meant is in doubt.
    fn member(
        &self,
        fi: usize,
        class: &str,
        name: &str,
        above: bool,
    ) -> (Vec<(FileId, u32)>, bool) {
        let mut at = (fi, class.to_string());
        let mut skip = above;
        let mut doubt = false;
        for _ in 0..MAX_STEPS {
            let (records, unsure) = self.named(at.0, &at.1);
            doubt |= unsure;
            if !skip {
                let found: Vec<(FileId, u32)> = records
                    .iter()
                    .flat_map(|&(f, c)| {
                        self.at((f, c))
                            .members
                            .iter()
                            .filter(|(n, _)| n == name)
                            .map(move |(_, at)| (self.facts[f].file, *at))
                    })
                    .collect();
                if !found.is_empty() {
                    return (found, doubt);
                }
            }
            skip = false;
            let base = records
                .iter()
                .find_map(|&r| Some((r.0, self.at(r).base.clone()?)));
            match base {
                Some(b) if b != at => at = b,
                _ => break,
            }
        }
        (Vec::new(), doubt)
    }

    /// The class whose function is written around `site`.
    fn around(&self, fi: usize, site: u32) -> Option<(&'a cgg_core::RClass, &'a str)> {
        let f = &self.facts[fi];
        let r = f.r.as_ref()?;
        let around = f
            .definitions
            .iter()
            .filter(|d| is_member(d) && holds(d, site))
            .max_by_key(|d| d.start_byte)?;
        r.classes.iter().find_map(|c| {
            c.members
                .iter()
                .find(|(_, at)| *at == around.start_byte)
                .map(|(n, _)| (c, n.as_str()))
        })
    }

    /// Every class's function of that name, those of the file's own package
    /// when it has any.
    fn any(&self, fi: usize, name: &str) -> Vec<(FileId, u32)> {
        let Some(all) = self.members.get(name) else {
            return Vec::new();
        };
        let root = root_of(&self.facts[fi]);
        let near = |f: usize| root_of(&self.facts[f]) == root;
        let own = all.iter().any(|(f, _)| near(*f));
        all.iter()
            .filter(|(f, _)| !own || near(*f))
            .map(|(f, at)| (self.facts[*f].file, *at))
            .collect()
    }

    /// What `receiver$name` names in file `fi` at the reference `r`.
    fn through(
        &self,
        fi: usize,
        r: &RefRecord,
        locals: &crate::scope::FileLocals,
    ) -> Found {
        let receiver = r.receiver_hint.trim();
        let name = r.name.as_str();
        let settled = |(defs, doubt)| Found {
            defs,
            doubt,
            guess: false,
        };
        let facts = self.facts[fi].r.as_deref();
        if let Some(class) = built(receiver) {
            return settled(self.member(fi, class, name, false));
        }
        if let Some(parent) = receiver
            .strip_prefix("ggproto_parent(")
            .and_then(|a| a.split(',').next())
        {
            return settled(self.member(fi, parent.trim(), name, false));
        }
        let (head, rest) = receiver.split_once('$').unwrap_or((receiver, ""));
        if matches!(head, "self" | "private" | ".self" | "super")
            && let Some((class, _)) = self.around(fi, r.site_byte)
        {
            if rest.is_empty() {
                return settled(self.member(fi, &class.name, name, head == "super"));
            }
            // `self$engine$run()`: what the class's methods put there.
            let mut held = facts.into_iter().flat_map(|f| &f.fields).filter(|w| {
                w.name == rest
                    && self
                        .around(fi, w.site_byte)
                        .is_some_and(|(c, _)| c.name == class.name)
            });
            if let Some(first) = held.next()
                && !first.class.is_empty()
                && held.all(|w| w.class == first.class)
            {
                return settled(self.member(fi, &first.class, name, false));
            }
            return self.guess(fi, name);
        }
        let shadow = locals.binding_at(head, r.site_byte);
        let bound = facts
            .into_iter()
            .flat_map(|f| &f.bound)
            .filter(|b| {
                b.name == head && b.start_byte <= r.site_byte && r.site_byte < b.end_byte
            })
            .max_by_key(|b| b.start_byte);
        if rest.is_empty()
            && let Some(b) = bound
            && !b.class.is_empty()
        {
            return settled(self.member(fi, &b.class, name, false));
        }
        if shadow.is_none() && bound.is_none() {
            let written = receiver.replace('$', ".");
            let (records, _) = self.named(fi, &written);
            if let Some(kind) = records.first().map(|c| self.at(*c).kind) {
                // `C$new()` runs the constructor; nothing else is called
                // through a class that makes objects.
                let makes = matches!(kind, RClassKind::R6 | RClassKind::Reference);
                return match (makes, name) {
                    (true, "new") => {
                        settled(self.member(fi, &written, "initialize", false))
                    }
                    (true, _) => Found::default(),
                    (false, _) => settled(self.member(fi, &written, name, false)),
                };
            }
        }
        self.guess(fi, name)
    }

    fn guess(&self, fi: usize, name: &str) -> Found {
        Found {
            defs: self.any(fi, name),
            doubt: true,
            guess: true,
        }
    }
}

/// What a receiver leads to.
#[derive(Default)]
struct Found {
    defs: Vec<(FileId, u32)>,
    doubt: bool,
    /// By the member's name alone.
    guess: bool,
}

/// `C` of a receiver written `C$new(…)`, with nothing after it.
fn built(receiver: &str) -> Option<&str> {
    let (class, args) = receiver.split_once("$new(")?;
    let mut depth = 1usize;
    let close = args.char_indices().find_map(|(i, c)| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        (depth == 0).then_some(i)
    })?;
    (close + 1 == args.len()
        && class
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':')))
    .then_some(class)
}

/// The S3 generic `name` is a method of: the longest of `generics` before a
/// dot (`as.list.foo` is `as.list`'s).
fn s3_generic<'n>(name: &'n str, generics: &dyn Fn(&str) -> bool) -> Option<&'n str> {
    name.rmatch_indices('.')
        .map(|(i, _)| &name[..i])
        .find(|g| !g.is_empty() && generics(g))
}

/// The S3 and S4 generics each file defines.
fn generics_of(f: &FileFacts) -> impl Iterator<Item = &str> {
    f.r.iter()
        .flat_map(|r| &r.dispatches)
        .filter(|d| d.kind != RDispatchKind::Next)
        .map(|d| d.generic.as_str())
}

/// The methods of the tree's generics.
struct Methods<'a> {
    facts: &'a [FileFacts],
    /// The files that define each generic.
    generics: HashMap<&'a str, Vec<usize>>,
    /// By generic: the method's file and definition.
    methods: HashMap<&'a str, Vec<(usize, &'a DefRecord)>>,
}

impl<'a> Methods<'a> {
    fn build(facts: &'a [FileFacts]) -> Self {
        let mut generics: HashMap<&str, Vec<usize>> = HashMap::new();
        for (fi, f) in facts.iter().enumerate() {
            for g in generics_of(f) {
                let files = generics.entry(g).or_default();
                if files.last() != Some(&fi) {
                    files.push(fi);
                }
            }
        }
        let known = |g: &str| generics.contains_key(g) || R_S3_GENERICS.contains(&g);
        let mut methods: HashMap<&str, Vec<(usize, &DefRecord)>> = HashMap::new();
        if !generics.is_empty() {
            for (fi, f) in facts.iter().enumerate().filter(|(_, f)| f.language == "r") {
                for d in &f.definitions {
                    if !f.module_level_defs.contains(&d.start_byte)
                        || generics.contains_key(d.simple_name.as_str())
                    {
                        continue;
                    }
                    let name = d.simple_name.as_str();
                    if let Some(g) =
                        r_s4_generic(name).or_else(|| s3_generic(name, &known))
                    {
                        methods.entry(g).or_default().push((fi, d));
                    }
                }
            }
        }
        Methods {
            facts,
            generics,
            methods,
        }
    }

    /// The methods a dispatch on `generic` in file `fi` can run: those of
    /// its own package, and those another package or script writes for it
    /// without a generic of the name of its own. Scripts in no package see
    /// one another's when one of them alone defines the generic, else those
    /// beside them.
    fn of(&self, fi: usize, generic: &str) -> Vec<(FileId, &'a DefRecord)> {
        let Some(all) = self.methods.get(generic) else {
            return Vec::new();
        };
        let none = Vec::new();
        let files = self.generics.get(generic).unwrap_or(&none);
        let root = root_of(&self.facts[fi]);
        let elsewhere: HashSet<&str> = files
            .iter()
            .map(|f| root_of(&self.facts[*f]))
            .filter(|r| *r != root)
            .collect();
        let crowded = root.is_empty()
            && files
                .iter()
                .filter(|f| root_of(&self.facts[**f]).is_empty())
                .count()
                > 1;
        all.iter()
            .filter(|(f, _)| {
                let theirs = root_of(&self.facts[*f]);
                if theirs == root {
                    !crowded || dir_of(&self.facts[*f]) == dir_of(&self.facts[fi])
                } else {
                    !elsewhere.contains(theirs)
                }
            })
            .map(|(f, d)| (self.facts[*f].file, *d))
            .collect()
    }
}

/// A file's index, what its references name, and the calls it gains.
type FileAnswers = (usize, Vec<(usize, Answer)>, Vec<(RefRecord, NsCall)>);

/// Where a name stands: the file's place in its package's load order, and
/// the byte.
type At = (u32, u32);

/// The names `g <- f` gives functions, by package root or, outside one, by
/// file, each with where it is given.
type Aliases<'a> = HashMap<(&'a str, FileId), HashMap<&'a str, (&'a str, At)>>;

fn alias_scope(f: &FileFacts) -> (&str, FileId) {
    match root_of(f) {
        "" => ("", f.file),
        root => (root, FileId::new(0)),
    }
}

fn aliases(facts: &[FileFacts]) -> Aliases<'_> {
    let mut out: Aliases<'_> = HashMap::new();
    let mut twice: HashSet<((&str, FileId), &str)> = HashSet::new();
    for f in facts {
        let order = f.r_package.as_ref().and_then(|p| p.load_order).unwrap_or(0);
        for a in f.r.iter().flat_map(|r| &r.aliases) {
            let scope = alias_scope(f);
            if out
                .entry(scope)
                .or_default()
                .insert(&a.name, (&a.target, (order, a.site_byte)))
                .is_some()
            {
                twice.insert((scope, &a.name));
            }
        }
    }
    for (scope, name) in twice {
        if let Some(names) = out.get_mut(&scope) {
            names.remove(name);
        }
    }
    out
}

/// Settles the calls of the R files (see the module). `fanout_cap`: at `0`
/// nothing is guessed.
pub fn settle(facts: &mut [FileFacts], fanout_cap: usize) {
    if !facts.iter().any(|f| f.language == "r") {
        return;
    }
    let mut answers: Vec<FileAnswers> = Vec::new();
    {
        let facts = &*facts;
        // By package root, and by the directory of a helper file.
        let mut package: Functions<'_> = HashMap::new();
        let mut helpers: Functions<'_> = HashMap::new();
        // Each package's root by name; empty when two share it.
        let mut roots: HashMap<&str, &str> = HashMap::new();
        for f in facts.iter().filter(|f| f.language == "r") {
            let Some(p) = &f.r_package else {
                continue;
            };
            let (into, key) = match p.load_order {
                Some(_) => (&mut package, p.root.as_str()),
                None if is_helper(f) => (&mut helpers, dir_of(f)),
                None => continue,
            };
            roots
                .entry(&p.name)
                .and_modify(|r| {
                    if *r != p.root {
                        *r = "";
                    }
                })
                .or_insert(&p.root);
            for (name, all) in at_file_level(f) {
                into.entry((key, name)).or_default().extend(all);
            }
        }
        // Every function's name, and those of the ones no object holds.
        let defined: HashSet<&str> = facts
            .iter()
            .filter(|f| f.language == "r")
            .flat_map(|f| &f.definitions)
            .map(|d| d.simple_name.as_str())
            .collect();
        let in_tree: HashSet<&str> = facts
            .iter()
            .filter(|f| f.language == "r")
            .flat_map(|f| &f.definitions)
            .filter(|d| !is_member(d))
            .map(|d| d.simple_name.as_str())
            .collect();
        let global: HashSet<&str> = facts
            .iter()
            .filter(|f| f.language == "r")
            .flat_map(|f| {
                f.definitions
                    .iter()
                    .filter(|d| f.module_level_defs.contains(&d.start_byte))
            })
            .map(|d| d.simple_name.as_str())
            .collect();
        let classes = Classes::build(facts);
        let methods = Methods::build(facts);
        let aliases = aliases(facts);
        for (fi, f) in facts.iter().enumerate() {
            if f.language != "r" {
                continue;
            }
            let locals = crate::scope::FileLocals::build(f);
            let own = at_file_level(f);
            let mut nested: HashMap<&str, Vec<&DefRecord>> = HashMap::new();
            for d in &f.definitions {
                if !is_member(d) && !f.module_level_defs.contains(&d.start_byte) {
                    nested.entry(&d.simple_name).or_default().push(d);
                }
            }
            let names = aliases.get(&alias_scope(f));
            // The functions of the name at the file's level, its package's
            // or those its helpers define.
            // `before`: only what was assigned by then.
            let loaded = f.r_package.as_ref().is_some_and(|p| p.load_order.is_some());
            let free = |name: &str, before: Option<At>| -> (Vec<(FileId, u32)>, bool) {
                let by_then = |all: Option<&Vec<Assigned>>| match (all, before) {
                    (Some(all), Some(at)) => {
                        let seen = all.iter().filter(|a| a.at < at).cloned().collect();
                        in_force(Some(&seen))
                    }
                    (all, _) => in_force(all),
                };
                if !loaded && let Some(all) = own.get(name) {
                    return by_then(Some(all));
                }
                let Some(p) = &f.r_package else {
                    return (Vec::new(), false);
                };
                if !loaded {
                    let got = in_force(helpers.get(&(dir_of(f), name)));
                    if !got.0.is_empty() {
                        return got;
                    }
                }
                let of_package = package.get(&(p.root.as_str(), name));
                if loaded {
                    by_then(of_package)
                } else {
                    in_force(of_package)
                }
            };
            let mut found: Vec<(usize, Answer)> = Vec::new();
            for (ri, r) in f.references.iter().enumerate() {
                let name = r.name.as_str();
                if matches!(
                    r.receiver_hint.as_str(),
                    cgg_core::VALUE_REF_HINT | cgg_core::STRING_REF_HINT
                ) {
                    continue;
                }
                if r.path_receiver {
                    if !in_tree.contains(name) {
                        continue;
                    }
                    let named = r.receiver_hint.as_str();
                    let root = match &f.r_package {
                        Some(p) if p.name == named => p.root.as_str(),
                        _ => match roots.get(named) {
                            Some(r) => r,
                            None => {
                                found.push((ri, Answer::Outside(named.to_string())));
                                continue;
                            }
                        },
                    };
                    if root.is_empty() {
                        continue;
                    }
                    let (defs, doubt) = in_force(package.get(&(root, name)));
                    found.push((ri, Answer::Names(defs, doubt)));
                    continue;
                }
                if !r.receiver_hint.is_empty() {
                    let mut got = classes.through(fi, r, &locals);
                    if got.guess && (r.value_ref || fanout_cap == 0) {
                        got.defs.clear();
                    }
                    if r.value_ref && got.defs.is_empty() {
                        found.push((ri, Answer::Nothing));
                    } else if !got.defs.is_empty() || defined.contains(name) {
                        found.push((ri, Answer::Names(got.defs, got.doubt)));
                    }
                    continue;
                }
                // A reference class's methods call one another by name.
                if (name == "callSuper" || classes.members.contains_key(name))
                    && let Some((class, method)) = classes.around(fi, r.site_byte)
                    && class.kind == RClassKind::Reference
                    && !locals.shadows_bare_call(r)
                {
                    let (defs, doubt) = match name {
                        "callSuper" => classes.member(fi, &class.name, method, true),
                        _ => classes.member(fi, &class.name, name, false),
                    };
                    if !defs.is_empty() {
                        found.push((ri, Answer::Names(defs, doubt)));
                        continue;
                    }
                }
                let alias = names.and_then(|n| n.get(name));
                if alias.is_none() && !in_tree.contains(name) {
                    continue;
                }
                // Functions assigned in a function around the call.
                let around = nested.get(name).and_then(|all| {
                    let mut inner: Option<(u32, Vec<&DefRecord>)> = None;
                    for d in all {
                        let Some((from, to)) = d.nested_in else {
                            continue;
                        };
                        if !(from..to).contains(&r.site_byte) {
                            continue;
                        }
                        match &mut inner {
                            Some((at, _)) if *at > from => {}
                            Some((at, defs)) if *at == from => defs.push(d),
                            _ => inner = Some((from, vec![d])),
                        }
                    }
                    inner.map(|(_, defs)| defs)
                });
                if let Some(defs) = around {
                    let param = locals
                        .binding_decl_at(name, r.site_byte)
                        .is_some_and(|b| b.param);
                    // Another function's or test block's of the name is
                    // not meant.
                    let several = nested.get(name).map_or(0, Vec::len)
                        + usize::from(own.contains_key(name));
                    if several > 1 && !param {
                        let all: Vec<Assigned> = defs
                            .iter()
                            .map(|d| Assigned {
                                at: (0, d.start_byte),
                                conditional: d.conditional,
                                def: (f.file, d.start_byte),
                            })
                            .collect();
                        let (defs, doubt) = in_force(Some(&all));
                        found.push((ri, Answer::Names(defs, doubt)));
                    }
                    continue;
                }
                if locals.shadows_bare_call(r) {
                    continue;
                }
                let top_level = !f.definitions.iter().any(|d| holds(d, r.site_byte));
                let site = (top_level && !loaded).then_some((0, r.site_byte));
                let (mut defs, mut doubt) = free(name, site);
                // Both a function and another's name: which came last, or
                // under which condition, is not read.
                doubt |= !defs.is_empty() && alias.is_some();
                if defs.is_empty() {
                    let mut at = alias.copied();
                    for _ in 0..MAX_STEPS {
                        let Some((target, given)) = at else { break };
                        (defs, doubt) = match target.split_once("::") {
                            Some((p, n)) => {
                                let n = n.trim_start_matches(':');
                                let root = roots.get(p).copied().unwrap_or("");
                                in_force(package.get(&(root, n)))
                            }
                            None => free(target, Some(given)),
                        };
                        if !defs.is_empty() {
                            break;
                        }
                        at = names
                            .and_then(|n| n.get(target))
                            .filter(|(_, earlier)| *earlier < given)
                            .copied();
                    }
                }
                // Only a function some other function keeps to itself has
                // the name.
                let hidden = defs.is_empty()
                    && nested.get(name).is_some_and(|all| {
                        all.iter().all(|d| {
                            f.definitions.iter().any(|o| {
                                o.start_byte < d.start_byte && d.end_byte <= o.end_byte
                            })
                        })
                    })
                    && !global.contains(name);
                if hidden || !defs.is_empty() {
                    found.push((ri, Answer::Names(defs, doubt)));
                }
            }
            let mut added = Vec::new();
            for d in f.r.iter().flat_map(|r| &r.dispatches) {
                if fanout_cap == 0 {
                    break;
                }
                let around = f
                    .definitions
                    .iter()
                    .filter(|o| holds(o, d.site_byte))
                    .max_by_key(|o| o.start_byte);
                let Some(around) = around else { continue };
                let next = d.kind == RDispatchKind::Next;
                let generic = if next {
                    let known = |g: &str| methods.generics.contains_key(g);
                    match s3_generic(&around.simple_name, &known) {
                        Some(g) => g,
                        None => continue,
                    }
                } else {
                    d.generic.as_str()
                };
                // `NextMethod()`: of the methods left, the object's class
                // says which; the default one is what all end in.
                let default = format!("{generic}.default");
                let defs: Vec<(FileId, u32)> = methods
                    .of(fi, generic)
                    .into_iter()
                    .filter(|(file, m)| {
                        (*file, m.start_byte) != (f.file, around.start_byte)
                            && (!next || m.simple_name == default)
                            && (d.kind != RDispatchKind::S4
                                || r_s4_generic(&m.simple_name).is_some())
                    })
                    .map(|(file, m)| (file, m.start_byte))
                    .collect();
                if defs.is_empty() {
                    continue;
                }
                added.push((
                    RefRecord {
                        name: generic.to_string(),
                        site_line: d.site_line,
                        site_byte: d.site_byte,
                        ..Default::default()
                    },
                    NsCall {
                        qn: generic.to_string(),
                        defs,
                        doubtful: true,
                    },
                ));
            }
            if !found.is_empty() || !added.is_empty() {
                answers.push((fi, found, added));
            }
        }
    }
    for (fi, found, added) in answers {
        let f = &mut facts[fi];
        let mut nothing: HashSet<usize> = HashSet::new();
        for (ri, answer) in found {
            match answer {
                Answer::Names(defs, doubtful) => {
                    let r = &f.references[ri];
                    let qn = if defs.is_empty() {
                        format!("{}.{}", r.receiver_hint, r.name)
                    } else {
                        r.name.clone()
                    };
                    f.ns_calls.insert(ri, NsCall { qn, defs, doubtful });
                }
                Answer::Outside(package) => {
                    f.dep_receivers.insert(ri, package);
                }
                Answer::Nothing => {
                    nothing.insert(ri);
                }
            }
        }
        for (r, call) in added {
            f.ns_calls.insert(f.references.len(), call);
            f.references.push(r);
        }
        if !nothing.is_empty() {
            drop_references(f, &nothing);
        }
    }
}

/// Removes the references at `gone`, keeping what is recorded by index.
fn drop_references(f: &mut FileFacts, gone: &HashSet<usize>) {
    let mut to: HashMap<usize, usize> = HashMap::new();
    let mut at = 0;
    f.references = std::mem::take(&mut f.references)
        .into_iter()
        .enumerate()
        .filter(|(i, _)| !gone.contains(i))
        .map(|(i, r)| {
            to.insert(i, at);
            at += 1;
            r
        })
        .collect();
    let moved = |i: usize| to.get(&i).copied();
    f.ns_calls = std::mem::take(&mut f.ns_calls)
        .into_iter()
        .filter_map(|(i, c)| Some((moved(i)?, c)))
        .collect();
    f.dep_receivers = std::mem::take(&mut f.dep_receivers)
        .into_iter()
        .filter_map(|(i, c)| Some((moved(i)?, c)))
        .collect();
}

/// The functions assigned at a file's own level, by name.
fn at_file_level(f: &FileFacts) -> HashMap<&str, Vec<Assigned>> {
    let mut out: HashMap<&str, Vec<Assigned>> = HashMap::new();
    let level: HashSet<u32> = f.module_level_defs.iter().copied().collect();
    let order = f.r_package.as_ref().and_then(|p| p.load_order).unwrap_or(0);
    for d in &f.definitions {
        if level.contains(&d.start_byte) {
            out.entry(&d.simple_name).or_default().push(Assigned {
                at: (order, d.start_byte),
                conditional: d.conditional,
                def: (f.file, d.start_byte),
            });
        }
    }
    out
}

enum Answer {
    /// The function's definitions ([`in_force`]); none when the package
    /// has no such one.
    Names(Vec<(FileId, u32)>, bool),
    /// A package outside the tree.
    Outside(String),
    /// A value that names no function: no reference at all.
    Nothing,
}

/// The R functions run by what the tree does not show, by file and first
/// byte, each with why: a method of a generic declared outside the tree
/// (`print.foo`), one of a class whose base is, one the class system calls,
/// a published one, and a method called somewhere through a receiver of no
/// known class.
pub(crate) fn run_from_outside(
    graph: &Graph,
    facts: &[FileFacts],
) -> HashMap<(FileId, u32), String> {
    let mut out = HashMap::new();
    if !facts.iter().any(|f| f.language == "r") {
        return out;
    }
    let reached: HashSet<(FileId, u32)> = graph
        .edges
        .iter()
        .filter_map(|e| graph.callables.get(&e.dst))
        .filter(|n| n.language == "r")
        .map(|n| (n.file, n.start_byte))
        .collect();
    let generics: HashSet<&str> = facts.iter().flat_map(generics_of).collect();
    let classes = Classes::build(facts);
    let called: HashSet<&str> = facts
        .iter()
        .filter(|f| f.language == "r")
        .flat_map(|f| &f.references)
        .filter(|r| !r.receiver_hint.is_empty() && !r.path_receiver)
        .map(|r| r.name.as_str())
        .collect();
    for (fi, f) in facts.iter().enumerate().filter(|(_, f)| f.language == "r") {
        for at in f.r.iter().flat_map(|r| &r.published) {
            out.insert(
                (f.file, *at),
                "published, or held by an object of the file".to_string(),
            );
        }
        let level: HashSet<u32> = f.module_level_defs.iter().copied().collect();
        for d in f
            .definitions
            .iter()
            .filter(|d| level.contains(&d.start_byte))
        {
            let name = d.simple_name.as_str();
            let known = |g: &str| generics.contains(g) || R_S3_GENERICS.contains(&g);
            let generic = r_s4_generic(name).or_else(|| s3_generic(name, &known));
            let at = (f.file, d.start_byte);
            match generic {
                Some(g) if !generics.contains(g) => {
                    out.entry(at).or_insert_with(|| {
                        format!("a method of `{g}`, declared outside the tree")
                    });
                }
                // More methods than the fan-out cap draws.
                Some(g) if !reached.contains(&at) => {
                    out.entry(at)
                        .or_insert_with(|| format!("one of the many methods of `{g}`"));
                }
                _ => {}
            }
        }
        for c in f.r.iter().flat_map(|r| &r.classes) {
            let outside = base_is_outside(&classes, fi, &c.name);
            for (name, at) in &c.members {
                let why = if outside {
                    "a method of a class that inherits one outside the tree"
                } else if R_CLASS_HOOKS.contains(&name.as_str()) {
                    "called by the class system"
                } else if called.contains(name.as_str()) {
                    "called by name through a receiver of no known class"
                } else {
                    continue;
                };
                out.entry((f.file, *at)).or_insert_with(|| why.to_string());
            }
        }
    }
    out
}

/// Whether a class of file `fi` inherits, at any distance, one the tree does
/// not declare.
fn base_is_outside(classes: &Classes, fi: usize, name: &str) -> bool {
    let mut at = (fi, name.to_string());
    for _ in 0..MAX_STEPS {
        let (records, _) = classes.named(at.0, &at.1);
        if records.is_empty() {
            return true;
        }
        match records
            .iter()
            .find_map(|&r| Some((r.0, classes.at(r).base.clone()?)))
        {
            Some(b) if b != at => at = b,
            _ => return false,
        }
    }
    false
}
