//! Starlark calls whose callee the source settles.
//!
//! A Starlark file sees its own top-level names, the names a `load` lists,
//! and the build tool's; nothing else of the tree. The plugin records what
//! each name holds ([`cgg_core::starlark::StarlarkFacts`]), looked up in its
//! scope; [`settle`] follows a call's callee through them: a loaded name to
//! the function the named file binds it to (its own `def`, or one it loads
//! and binds again), `paths.join` to the function `paths = struct(join =
//! _join)` puts there, `HANDLERS[kind](x)` to the functions of the dict.
//!
//! The answer goes on the reference ([`FileFacts::ns_calls`]), or
//! [`FileFacts::dep_receivers`] for a name of another repository. A call of
//! a member of a value that cannot be followed (a parameter) is matched to
//! the functions some `struct(…)` holds under that name, as a guess. A call
//! of a parameter is left as it was.

use cgg_core::ids::FileId;
use cgg_core::starlark::{
    STARLARK_CONTEXTS, STARLARK_VALUE_METHODS, StarExpr, StarSite, StarlarkFacts,
};
use cgg_core::{FileFacts, NsCall, RefRecord, VALUE_REF_HINT};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// How far a value is followed.
const MAX_DEPTH: usize = 48;
/// How many names one question reads.
const MAX_STEPS: usize = 2_000;
/// The most functions one value is followed to.
const MAX_FUNCS: usize = 64;

/// A function: the file (by index) and its start byte.
type Func = (usize, u32);

/// What a value is, as far as calling it goes.
#[derive(Clone, Debug, Default)]
struct Held<'a> {
    funcs: Vec<Func>,
    /// Tables and structs, with the file each is written in.
    tables: Vec<(usize, &'a StarExpr)>,
    /// The label of another repository's file it comes from.
    outside: Option<String>,
    /// It may be something the source does not show.
    unknown: bool,
    /// It may be a value of the build tool's, or data.
    plain: bool,
    /// Which of the functions it is, or that it is one, is a guess.
    guess: bool,
}

impl<'a> Held<'a> {
    fn unknown() -> Self {
        Held {
            unknown: true,
            ..Held::default()
        }
    }

    fn plain() -> Self {
        Held {
            plain: true,
            ..Held::default()
        }
    }

    fn add(&mut self, other: Held<'a>) {
        for f in other.funcs {
            if self.funcs.len() < MAX_FUNCS && !self.funcs.contains(&f) {
                self.funcs.push(f);
            }
        }
        if self.tables.len() < MAX_FUNCS {
            self.tables.extend(other.tables);
        }
        self.outside = self.outside.take().or(other.outside);
        self.unknown |= other.unknown;
        self.plain |= other.plain;
        self.guess |= other.guess;
    }
}

/// The file a label names.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    /// The files, and whether that is a guess.
    Files(Vec<usize>, bool),
    /// A file of the tree's repository that is not in the tree.
    Missing,
    /// Another repository's.
    Outside,
}

struct Tree<'a> {
    facts: &'a [FileFacts],
    files: Vec<usize>,
    by_path: HashMap<&'a Path, usize>,
    by_name: HashMap<&'a str, Vec<usize>>,
    /// The repositories of the tree by the name others call them.
    repos: HashMap<&'a str, Vec<&'a Path>>,
    /// Per file, what each of its loads names.
    loads: HashMap<usize, Vec<Target>>,
    vars: HashMap<(usize, u32), Held<'a>>,
    busy: HashSet<(usize, u32)>,
    /// Whether the question being answered came round to itself or went too
    /// far, and how many names it has read.
    cut: bool,
    steps: usize,
    members: HashMap<&'a str, Vec<Func>>,
}

fn star(f: &FileFacts) -> Option<&StarlarkFacts> {
    f.starlark.as_deref()
}

/// What was settled of a file's references.
#[derive(Default)]
struct Answers {
    calls: Vec<(usize, NsCall)>,
    outside: Vec<(usize, String)>,
    /// References the plugin did not record: a call of a table's element, a
    /// struct's member written as a value.
    added: Vec<(RefRecord, NsCall)>,
    /// The import records that name the tree's own files through the
    /// repository's name, and their labels without it.
    own_labels: Vec<(u32, String)>,
}

/// Settles the calls of every Starlark file. A no-op without one.
pub fn settle(facts: &mut [FileFacts], fanout_cap: usize) {
    if !facts.iter().any(|f| f.starlark.is_some()) {
        return;
    }
    let answers = Tree::build(facts).answers(fanout_cap);
    for (fi, found) in answers {
        let f = &mut facts[fi];
        f.ns_calls.extend(found.calls);
        f.dep_receivers.extend(found.outside);
        for (r, call) in found.added {
            f.ns_calls.insert(f.references.len(), call);
            f.references.push(r);
        }
        for (site, label) in found.own_labels {
            for i in f.imports.iter_mut().filter(|i| i.site_byte == site) {
                i.path.clone_from(&label);
            }
        }
    }
    for f in facts {
        f.starlark = None;
    }
}

/// Of `of`, the ones sharing the longest directory with `from`.
fn nearest<T: Copy>(from: &Path, of: &[T], path: impl Fn(T) -> PathBuf) -> Vec<T> {
    let shared = |p: &Path| {
        from.components()
            .zip(p.components())
            .take_while(|(a, b)| a == b)
            .count()
    };
    let best = of.iter().map(|t| shared(&path(*t))).max();
    of.iter()
        .copied()
        .filter(|t| Some(shared(&path(*t))) == best)
        .collect()
}

impl<'a> Tree<'a> {
    fn build(facts: &'a [FileFacts]) -> Self {
        let mut t = Tree {
            facts,
            files: Vec::new(),
            by_path: HashMap::new(),
            by_name: HashMap::new(),
            repos: HashMap::new(),
            loads: HashMap::new(),
            vars: HashMap::new(),
            busy: HashSet::new(),
            cut: false,
            steps: 0,
            members: HashMap::new(),
        };
        for (fi, f) in facts.iter().enumerate() {
            let Some(s) = star(f) else { continue };
            t.files.push(fi);
            t.by_path.entry(f.path.as_path()).or_insert(fi);
            if let Some(name) = f.path.file_name().and_then(|n| n.to_str()) {
                t.by_name.entry(name).or_default().push(fi);
            }
            let dir = f.path.parent().unwrap_or(Path::new(""));
            for name in &s.public_names {
                let dirs = t.repos.entry(name.as_str()).or_default();
                if !dirs.contains(&dir) {
                    dirs.push(dir);
                }
            }
        }
        for fi in t.files.clone() {
            let found = star(&facts[fi])
                .into_iter()
                .flat_map(|s| &s.loads)
                .map(|(label, _)| t.target(fi, label))
                .collect();
            t.loads.insert(fi, found);
        }
        for fi in t.files.clone() {
            for (key, value) in star(&facts[fi]).into_iter().flat_map(|s| &s.members) {
                let held = t.eval(fi, value, 0);
                let slot = t.members.entry(key.as_str()).or_default();
                for f in held.funcs {
                    if !slot.contains(&f) {
                        slot.push(f);
                    }
                }
            }
        }
        t
    }

    /// The repository a file is in: the nearest directory above it holding
    /// a `WORKSPACE`, `WORKSPACE.bazel` or `MODULE.bazel`.
    fn root_of(&self, dir: &'a Path) -> Option<&'a Path> {
        const MARKERS: [&str; 3] = ["WORKSPACE", "WORKSPACE.bazel", "MODULE.bazel"];
        dir.ancestors().find(|a| self.holds(a, &MARKERS))
    }

    fn holds(&self, dir: &Path, names: &[&str]) -> bool {
        names
            .iter()
            .any(|m| self.by_path.contains_key(dir.join(m).as_path()))
    }

    /// Whether the files of `root` call their repository `name`.
    fn own_name(&self, root: &Path, name: &str) -> bool {
        ["WORKSPACE", "WORKSPACE.bazel", "MODULE.bazel"]
            .iter()
            .filter_map(|m| self.by_path.get(root.join(m).as_path()))
            .filter_map(|fi| star(&self.facts[*fi]))
            .any(|s| s.own_names.iter().any(|n| n == name))
    }

    fn below(&self, dir: &Path, rel: &str) -> Option<usize> {
        [rel.to_string(), format!("{rel}.bzl")]
            .iter()
            .find_map(|r| self.by_path.get(dir.join(r).as_path()).copied())
    }

    /// The file a `load()` label names. `//pkg:file.bzl` is `pkg/file.bzl`
    /// in the loading file's repository, or, where the tree shows none, in
    /// the nearest directory above under which it exists (a Buck cell, a
    /// tree analyzed below its root). `@name//pkg:file.bzl` is that file
    /// when the repository calls itself `name` (`@//…` and `@@//…` are the
    /// main one), and a guess when another repository of the tree does.
    /// A relative label (`:file.bzl`, `file.bzl`) is in the loading file's
    /// package: the nearest directory holding a `BUILD`, `BUILD.bazel` or
    /// `BUCK`, else the file's own.
    fn target(&self, fi: usize, label: &str) -> Target {
        let path = self.facts[fi].path.as_path();
        let dir = path.parent().unwrap_or(Path::new(""));
        let label = label.trim();
        let root = self.root_of(dir);
        let (repo, rest) = match label.strip_prefix('@') {
            Some(named) => {
                let named = named.strip_prefix('@').unwrap_or(named);
                let Some((repo, rest)) = named.split_once("//") else {
                    return Target::Outside;
                };
                // `@@name+//` is the canonical form.
                (repo.trim_end_matches(['+', '~']), Some(rest))
            }
            None => ("", label.strip_prefix("//")),
        };
        let Some(rest) = rest else {
            // Relative: `:name`, `name`, or (old style) `pkg:name` read as a
            // path below the package.
            let name = label.trim_start_matches(':').replace(':', "/");
            if name.is_empty() {
                return Target::Missing;
            }
            let package = dir
                .ancestors()
                .find(|a| self.holds(a, &["BUILD", "BUILD.bazel", "BUCK"]));
            return package
                .into_iter()
                .chain(std::iter::once(dir))
                .find_map(|base| self.below(base, &name))
                .map_or(Target::Missing, |f| Target::Files(vec![f], false));
        };
        let (pkg, name) = match rest.split_once(':') {
            Some((p, n)) => (p, n),
            // `//pkg/x` is `//pkg/x:x`.
            None => (rest, rest.rsplit('/').next().unwrap_or(rest)),
        };
        let pkg = pkg.trim_matches('/');
        let rel = match pkg.is_empty() {
            true => name.to_string(),
            false => format!("{pkg}/{name}"),
        };
        if !repo.is_empty() && !root.is_some_and(|r| self.own_name(r, repo)) {
            let Some(roots) = self.repos.get(repo) else {
                return Target::Outside;
            };
            let found: Vec<usize> = nearest(dir, roots, |r| r.to_path_buf())
                .into_iter()
                .filter_map(|r| self.below(r, &rel))
                .collect();
            return match found.is_empty() {
                true => Target::Outside,
                false => Target::Files(found, true),
            };
        }
        if let Some(f) = root.and_then(|r| self.below(r, &rel)) {
            return Target::Files(vec![f], false);
        }
        if !repo.is_empty() {
            return Target::Missing;
        }
        if let Some(f) = dir.ancestors().find_map(|a| self.below(a, &rel)) {
            return Target::Files(vec![f], root.is_some());
        }
        // The tree does not show where the label's root is.
        let suffixes = [PathBuf::from(&rel), PathBuf::from(format!("{rel}.bzl"))];
        let ending: Vec<usize> = suffixes
            .iter()
            .filter_map(|s| s.file_name().and_then(|n| n.to_str()))
            .flat_map(|n| self.by_name.get(n).into_iter().flatten())
            .copied()
            .filter(|f| suffixes.iter().any(|s| self.facts[*f].path.ends_with(s)))
            .collect();
        let found = nearest(dir, &ending, |f| self.facts[f].path.clone());
        match found.is_empty() {
            true => Target::Missing,
            false => Target::Files(found, true),
        }
    }

    fn var(&mut self, fi: usize, v: u32, depth: usize) -> Held<'a> {
        if let Some(known) = self.vars.get(&(fi, v)) {
            return known.clone();
        }
        let Some(var) = star(&self.facts[fi]).and_then(|s| s.vars.get(v as usize)) else {
            return Held::unknown();
        };
        if self.busy.is_empty() {
            (self.cut, self.steps) = (false, 0);
        }
        self.steps += 1;
        if depth > MAX_DEPTH || self.steps > MAX_STEPS || !self.busy.insert((fi, v)) {
            self.cut = true;
            return Held::unknown();
        }
        let mut held = Held::default();
        for e in &var.values {
            held.add(self.eval(fi, e, depth + 1));
        }
        self.busy.remove(&(fi, v));
        // An answer cut short holds for the question asked, not for one met
        // on the way to it.
        if self.busy.is_empty() || !self.cut {
            self.vars.insert((fi, v), held.clone());
        }
        held
    }

    fn eval(&mut self, fi: usize, e: &'a StarExpr, depth: usize) -> Held<'a> {
        if depth > MAX_DEPTH {
            return Held::unknown();
        }
        match e {
            StarExpr::Unknown | StarExpr::Param(_) => Held::unknown(),
            // Calling it fails: no other value of the name is in doubt.
            StarExpr::None => Held::default(),
            StarExpr::Plain | StarExpr::Builtin(_) => Held::plain(),
            StarExpr::Var(v) => self.var(fi, *v, depth),
            StarExpr::Def(at) => Held {
                funcs: vec![(fi, *at)],
                ..Held::default()
            },
            StarExpr::Loaded(load, name) => self.loaded(fi, *load, name, depth),
            StarExpr::Struct { .. } | StarExpr::Table(_) => Held {
                tables: vec![(fi, e)],
                ..Held::default()
            },
            // Without its members, a value like any other.
            StarExpr::Module(_) => Held::unknown(),
            StarExpr::Member(on, name) => {
                if let StarExpr::Module(m) = self.written(fi, on) {
                    return self.module_member(fi, *m, name, depth);
                }
                let on = self.eval(fi, on, depth + 1);
                let mut held = self.rest(&on);
                for (at, table) in on.tables {
                    // A dict's or a list's member is a method of it.
                    let StarExpr::Struct { members, open } = table else {
                        held.plain = true;
                        continue;
                    };
                    match members.iter().find(|(k, _)| k == name) {
                        Some((_, v)) => held.add(self.eval(at, v, depth + 1)),
                        None if *open => held.unknown = true,
                        None => held.plain = true,
                    }
                }
                held
            }
            StarExpr::Index(on, key) => {
                let on = self.eval(fi, on, depth + 1);
                self.element(on, key.as_deref(), depth)
            }
            StarExpr::Call(callee) => {
                if let StarExpr::Member(on, method) = &**callee
                    && matches!(method.as_str(), "get" | "pop" | "values" | "setdefault")
                {
                    let on = self.eval(fi, on, depth + 1);
                    let table =
                        |(_, t): &(usize, &StarExpr)| matches!(t, StarExpr::Table(_));
                    if !on.tables.is_empty() && on.tables.iter().all(table) {
                        return match method == "values" {
                            true => on,
                            false => self.element(on, None, depth),
                        };
                    }
                }
                let of = self.eval(fi, callee, depth + 1);
                let mut held = Held {
                    outside: of.outside.clone(),
                    // A provider's instance, a macro's result.
                    unknown: of.unknown
                        || of.plain && !matches!(&**callee, StarExpr::Builtin(_)),
                    plain: of.plain,
                    guess: of.guess || of.funcs.len() > 1,
                    ..Held::default()
                };
                for (at, start) in of.funcs {
                    let results = star(&self.facts[at])
                        .and_then(|s| s.results.get(&start))
                        .map_or(&[][..], Vec::as_slice);
                    for r in results {
                        held.add(self.eval(at, r, depth + 1));
                    }
                }
                held
            }
            StarExpr::Forward(to) => {
                let to = self.eval(fi, to, depth + 1);
                match to.funcs.is_empty() {
                    true => Held::plain(),
                    false => Held {
                        funcs: to.funcs,
                        guess: true,
                        ..Held::default()
                    },
                }
            }
            StarExpr::Choice(of) => {
                let mut held = Held::default();
                for e in of {
                    held.add(self.eval(fi, e, depth + 1));
                }
                held
            }
        }
    }

    /// What a member or an element of `on` is, its tables aside.
    fn rest(&self, on: &Held<'a>) -> Held<'a> {
        Held {
            outside: on.outside.clone(),
            unknown: on.unknown,
            plain: on.plain || !on.funcs.is_empty(),
            guess: on.guess,
            ..Held::default()
        }
    }

    fn element(&mut self, on: Held<'a>, key: Option<&str>, depth: usize) -> Held<'a> {
        let mut held = self.rest(&on);
        // Which entry it is, or that no other took its place, is a guess.
        held.guess = true;
        let entries = |t: &'a StarExpr| match t {
            StarExpr::Table(items) => items.as_slice(),
            _ => &[],
        };
        let has_key = key.is_some_and(|k| {
            let mut all = on.tables.iter().flat_map(|(_, t)| entries(t));
            all.any(|(name, _)| name.as_deref() == Some(k))
        });
        // No entry is written under the key: one under a key the source
        // computes, or one it does not show.
        held.unknown |= key.is_some() && !has_key;
        for (at, table) in on.tables {
            held.unknown |= !matches!(table, StarExpr::Table(_));
            for (name, v) in entries(table) {
                let may = match key {
                    Some(_) if has_key => name.as_deref() == key,
                    Some(_) => name.is_none(),
                    None => true,
                };
                if may {
                    held.add(self.eval(at, v, depth + 1));
                }
            }
        }
        held
    }

    /// A member of the file `import_module` names: a path from the calling
    /// file (`./x.star`), from the package's root (`/src/x.star`), or of a
    /// package by its address (`github.com/org/package/src/x.star`).
    fn module_member(&mut self, fi: usize, m: u32, name: &str, depth: usize) -> Held<'a> {
        let Some(path) = star(&self.facts[fi]).and_then(|s| s.modules.get(m as usize))
        else {
            return Held::unknown();
        };
        let dir = self.facts[fi].path.parent().unwrap_or(Path::new(""));
        let above = |rel: &str| dir.ancestors().find_map(|a| self.below(a, rel));
        let (file, guess) = if path.starts_with('.') {
            let at = crate::cross_file::normalize_lexically(&dir.join(path));
            (self.by_path.get(at.as_path()).copied(), false)
        } else if let Some(rel) = path.strip_prefix('/') {
            (above(rel), false)
        } else {
            let rel: Vec<&str> = path.splitn(4, '/').skip(3).collect();
            (rel.first().and_then(|r| above(r)), true)
        };
        let var = file.and_then(|f| {
            let v = star(&self.facts[f])?.names.get(name)?;
            Some((f, *v))
        });
        match var {
            Some((f, v)) => {
                let mut held = self.var(f, v, depth + 1);
                held.guess |= guess;
                held
            }
            None => Held {
                outside: (guess && file.is_none()).then(|| path.clone()),
                plain: !guess || file.is_some(),
                ..Held::default()
            },
        }
    }

    fn loaded(&mut self, fi: usize, load: u32, name: &str, depth: usize) -> Held<'a> {
        let target = self.loads.get(&fi).and_then(|l| l.get(load as usize));
        match target.cloned() {
            Some(Target::Files(files, guess)) => {
                let mut held = Held {
                    guess: guess || files.len() > 1,
                    ..Held::default()
                };
                for f in files {
                    let var = star(&self.facts[f]).and_then(|s| s.names.get(name));
                    match var {
                        Some(v) => held.add(self.var(f, *v, depth + 1)),
                        None => held.plain = true,
                    }
                }
                held
            }
            Some(Target::Outside) => Held {
                outside: star(&self.facts[fi])
                    .and_then(|s| s.loads.get(load as usize))
                    .map(|(label, _)| label.clone()),
                ..Held::default()
            },
            Some(Target::Missing) | None => Held::plain(),
        }
    }

    /// The functions some struct of the tree holds under `name`, for a call
    /// of that member of a value nothing is known of: the calling file's, or
    /// all of them.
    fn by_member(&self, fi: usize, on: &StarExpr, name: &str, cap: usize) -> Vec<Func> {
        let context = |e: &StarExpr| matches!(e, StarExpr::Param(p) if STARLARK_CONTEXTS.contains(&p.as_str()));
        let refused = match self.written(fi, on) {
            // What a call gives (`expect.that_str(s).equals(t)`) is most
            // often another library's object.
            StarExpr::Call(_) => true,
            StarExpr::Member(up, m) => m == "actions" || context(self.written(fi, up)),
            e => context(e),
        };
        if refused || cap == 0 || STARLARK_VALUE_METHODS.contains(&name) {
            return Vec::new();
        }
        let all = self.members.get(name).map_or(&[][..], Vec::as_slice);
        let own: Vec<Func> = all.iter().copied().filter(|(f, _)| *f == fi).collect();
        let found = match own.is_empty() {
            true => all.to_vec(),
            false => own,
        };
        match found.len() > cap {
            true => Vec::new(),
            false => found,
        }
    }

    /// A name's one value, or the expression itself.
    fn written<'e>(&self, fi: usize, e: &'e StarExpr) -> &'e StarExpr
    where
        'a: 'e,
    {
        let StarExpr::Var(v) = e else { return e };
        match star(&self.facts[fi]).and_then(|s| s.vars.get(*v as usize)) {
            Some(var) if var.values.len() == 1 => &var.values[0],
            _ => e,
        }
    }

    fn file_level(&self, fi: usize, v: u32) -> bool {
        star(&self.facts[fi])
            .and_then(|s| s.vars.get(v as usize))
            .is_some_and(|v| v.file_level)
    }

    fn named(&self, written: &str, funcs: &[Func], doubtful: bool) -> NsCall {
        let defs: Vec<(FileId, u32)> = funcs
            .iter()
            .map(|(f, at)| (self.facts[*f].file, *at))
            .collect();
        NsCall {
            qn: self.name_of(funcs).unwrap_or(written).to_string(),
            doubtful: doubtful || defs.len() > 1,
            defs,
        }
    }

    fn name_of(&self, funcs: &[Func]) -> Option<&'a str> {
        let (f, at) = funcs.first()?;
        self.facts[*f]
            .definitions
            .iter()
            .find(|d| d.start_byte == *at)
            .map(|d| d.simple_name.as_str())
    }

    fn answers(mut self, cap: usize) -> Vec<(usize, Answers)> {
        let files = self.files.clone();
        files
            .into_iter()
            .map(|fi| (fi, self.file(fi, cap)))
            .collect()
    }

    fn file(&mut self, fi: usize, cap: usize) -> Answers {
        let f = &self.facts[fi];
        let mut out = Answers::default();
        let Some(s) = star(f) else { return out };
        let mut calls: HashMap<(u32, u32), &'a StarSite> = HashMap::new();
        for c in &s.calls {
            calls.insert((c.site_byte, c.receiver_len), c);
        }
        let mut values: HashMap<u32, &'a StarSite> = HashMap::new();
        for v in s.values.iter().filter(|v| v.receiver_len == 0) {
            values.insert(v.site_byte, v);
        }
        for (ri, r) in f.references.iter().enumerate() {
            if r.receiver_hint == VALUE_REF_HINT {
                if let Some(v) = values.get(&r.site_byte) {
                    let held = self.eval(fi, &v.callee, 0);
                    if held.funcs.is_empty() && held.unknown {
                        continue;
                    }
                    let doubt = held.guess || held.unknown;
                    out.calls
                        .push((ri, self.named(&r.name, &held.funcs, doubt)));
                }
                continue;
            }
            let key = (r.site_byte, r.receiver_hint.len() as u32);
            let Some(call) = calls.get(&key) else {
                continue;
            };
            self.call(fi, ri, r, &call.callee, cap, &mut out);
        }
        for site in &s.element_calls {
            let held = self.eval(fi, &site.callee, 0);
            self.add(site, held, String::new(), &mut out);
        }
        for site in s.values.iter().filter(|v| v.receiver_len > 0) {
            let held = self.eval(fi, &site.callee, 0);
            self.add(site, held, VALUE_REF_HINT.to_string(), &mut out);
        }
        let found = self.loads.get(&fi).into_iter().flatten();
        for ((label, site), target) in s.loads.iter().zip(found) {
            if let (Some(at), Target::Files(..) | Target::Missing) =
                (label.find("//"), target)
                && label.starts_with('@')
            {
                out.own_labels.push((*site, label[at..].to_string()));
            }
        }
        out
    }

    fn call(
        &mut self,
        fi: usize,
        ri: usize,
        r: &RefRecord,
        callee: &'a StarExpr,
        cap: usize,
        out: &mut Answers,
    ) {
        // What a function's own `lambda` calls it calls already.
        if let StarExpr::Var(v) = callee
            && !self.file_level(fi, *v)
            && matches!(self.written(fi, callee), StarExpr::Forward(_))
        {
            return;
        }
        let held = self.eval(fi, callee, 0);
        if !held.funcs.is_empty() {
            let doubt =
                held.guess || held.unknown || held.plain || held.outside.is_some();
            out.calls
                .push((ri, self.named(&r.name, &held.funcs, doubt)));
            return;
        }
        if let Some(label) = held.outside.filter(|_| !held.unknown) {
            out.outside.push((ri, label));
            return;
        }
        match callee {
            StarExpr::Member(on, name) if held.unknown => {
                let found = self.by_member(fi, on, name, cap);
                out.calls.push((ri, self.named(&r.name, &found, true)));
            }
            // A parameter or a local: what it holds is not known.
            StarExpr::Var(v) if !self.file_level(fi, *v) => {}
            _ => out.calls.push((ri, self.named(&r.name, &[], false))),
        }
    }

    /// Records a reference the plugin left out, where it names a function.
    fn add(&self, site: &StarSite, held: Held<'a>, receiver: String, out: &mut Answers) {
        let Some(name) = self.name_of(&held.funcs) else {
            return;
        };
        let doubt = held.guess || held.unknown || held.plain;
        out.added.push((
            RefRecord {
                name: name.to_string(),
                receiver_hint: receiver,
                site_line: site.line,
                site_byte: site.site_byte,
                ..Default::default()
            },
            self.named(name, &held.funcs, doubt),
        ));
    }
}
