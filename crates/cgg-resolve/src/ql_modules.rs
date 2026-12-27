//! What a QL name means, read through the modules of the tree.
//!
//! A QL name is looked up in the modules around it, innermost first: what
//! each declares, and what each imports. An import that is not `private`
//! hands on what it brings, so `DataFlow::Node` is the class `Node` of
//! whatever file the module `DataFlow` gets it from. `module Flow =
//! Make<Config>;` is another name of `Make`, wherever it is written. The
//! plugin records each file's modules, imports, classes and predicates
//! ([`cgg_core::ql::QlFacts`]); [`settle`] looks up the predicate every
//! call names: `p(x)`, `M::p(x)`, and `x.p()` with `x` of a written type.
//!
//! The answer goes on the reference ([`FileFacts::ns_calls`]). A name this
//! reading does not find keeps the one by name. Several answers (two files
//! an import may mean, two bases that declare the member) are all given.

use cgg_core::ids::FileId;
use cgg_core::ql::{QlClass, QlFacts, QlPredicate};
use cgg_core::{FileFacts, NsCall, RefRecord};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

/// How many aliases, or classes above one another, are followed.
const MAX_DEPTH: usize = 24;
/// How many times the imports are read, each time through those already
/// followed: `import M::Inner` needs what `M` imports.
const MAX_ROUNDS: usize = 4;
/// How many modules' imports are kept summed up at once.
const MAX_BROUGHT: usize = 4_096;

/// A module of the tree: an index in [`Tree::modules`].
type Module = usize;
/// A class: its file and its index there.
type Class = (usize, u32);
/// A predicate: its file and its start byte.
type Def = (usize, u32);
/// A set of modules, one bit each.
type Bits = Vec<u64>;

fn has(set: &Bits, m: Module) -> bool {
    set[m / 64] & (1 << (m % 64)) != 0
}

/// Whether `m` was not in `set` yet.
fn put(set: &mut Bits, m: Module) -> bool {
    let new = !has(set, m);
    set[m / 64] |= 1 << (m % 64);
    new
}

/// Settles the calls of every QL file. A no-op without one.
pub fn settle(facts: &mut [FileFacts]) {
    if !facts.iter().any(|f| f.ql.is_some()) {
        return;
    }
    let mut answers: Vec<(usize, usize, NsCall)> = Vec::new();
    {
        let mut tree = Tree::build(facts);
        for fi in tree.files.clone() {
            let places = tree.places(fi);
            for (ri, r) in facts[fi].references.iter().enumerate() {
                let defs = tree.callees(places[ri], r);
                if !defs.is_empty() {
                    let defs = defs.iter().map(|(f, at)| (facts[*f].file, *at)).collect();
                    answers.push((fi, ri, NsCall::new(r.name.clone(), defs)));
                }
            }
        }
    }
    for (fi, ri, call) in answers {
        facts[fi].ns_calls.insert(ri, call);
    }
    for f in facts {
        f.ql = None;
    }
}

/// Per module, its imports with an `as`: the name, the modules it is for,
/// whether it is private.
type Named<'a> = HashMap<Module, Vec<(&'a str, Vec<Module>, bool)>>;

struct Tree<'a> {
    facts: &'a [FileFacts],
    files: Vec<usize>,
    /// Each module's file and its index there.
    modules: Vec<(usize, u32)>,
    /// The first module of each file: the file itself.
    first: HashMap<usize, Module>,
    /// The modules written in each, by name.
    children: HashMap<(Module, &'a str), Vec<Module>>,
    /// The modules that hold one of each name, or import one `as` it.
    holders: HashMap<&'a str, Vec<Module>>,
    predicates: HashMap<&'a str, Vec<(Module, &'a QlPredicate)>>,
    classes: HashMap<&'a str, Vec<(Module, Class)>>,
    /// The member predicates of each class.
    members: HashMap<Class, Vec<&'a QlPredicate>>,
    /// Per module, its imports: the modules each names, and whether it is
    /// private.
    imports: Vec<Vec<(Vec<Module>, bool)>>,
    /// Per module, its imports with an `as`.
    named: Named<'a>,
    reach: HashMap<Module, Rc<Bits>>,
    /// The modules whose declarations the imports of each bring into it.
    brought: HashMap<Module, Rc<Bits>>,
    meant: HashMap<Module, Rc<Vec<Module>>>,
    /// The aliases being read, which their own right sides do not mean.
    reading: Vec<Module>,
    module_memo: HashMap<(Module, &'a str), Found<Module>>,
    type_memo: HashMap<(Module, String), Rc<Vec<Class>>>,
    member_memo: HashMap<(Class, &'a str, u32), Rc<Vec<Def>>>,
    predicate_memo: HashMap<(Module, &'a str, u32), Found<Def>>,
}

/// What a lookup through the enclosing modules found.
#[derive(Clone, Debug)]
enum Found<T> {
    /// A parameter of a module around it.
    Parameter,
    These(Rc<Vec<T>>),
}

impl<T> Found<T> {
    fn these(self) -> Rc<Vec<T>> {
        match self {
            Found::Parameter => Rc::new(Vec::new()),
            Found::These(v) => v,
        }
    }
}

fn add<T: PartialEq + Copy>(to: &mut Vec<T>, of: &[T]) {
    for t in of {
        if !to.contains(t) {
            to.push(*t);
        }
    }
}

impl<'a> Tree<'a> {
    fn build(facts: &'a [FileFacts]) -> Self {
        let mut t = Tree {
            facts,
            files: (0..facts.len())
                .filter(|&i| facts[i].ql.is_some())
                .collect(),
            modules: Vec::new(),
            first: HashMap::new(),
            children: HashMap::new(),
            predicates: HashMap::new(),
            classes: HashMap::new(),
            members: HashMap::new(),
            imports: Vec::new(),
            named: HashMap::new(),
            holders: HashMap::new(),
            brought: HashMap::new(),
            reach: HashMap::new(),
            meant: HashMap::new(),
            reading: Vec::new(),
            module_memo: HashMap::new(),
            type_memo: HashMap::new(),
            member_memo: HashMap::new(),
            predicate_memo: HashMap::new(),
        };
        for &fi in &t.files {
            let base = t.modules.len();
            t.first.insert(fi, base);
            for (mi, m) in t.ql(fi).modules.iter().enumerate() {
                t.modules.push((fi, mi as u32));
                if mi > 0 {
                    t.children
                        .entry((base + m.parent as usize, m.name.as_str()))
                        .or_default()
                        .push(base + mi);
                }
            }
            for p in &t.ql(fi).predicates {
                match p.class {
                    Some(c) => t.members.entry((fi, c)).or_default().push(p),
                    None => t
                        .predicates
                        .entry(p.name.as_str())
                        .or_default()
                        .push((base + p.module as usize, p)),
                }
            }
            for (ci, c) in t.ql(fi).classes.iter().enumerate() {
                t.classes
                    .entry(c.name.as_str())
                    .or_default()
                    .push((base + c.module as usize, (fi, ci as u32)));
            }
        }
        t.follow_imports();
        t
    }

    fn ql(&self, fi: usize) -> &'a QlFacts {
        // Every file of `files` has them.
        self.facts[fi].ql.as_deref().expect("a QL file")
    }

    fn class(&self, (fi, ci): Class) -> &'a QlClass {
        &self.ql(fi).classes[ci as usize]
    }

    fn module(&self, m: Module) -> &'a cgg_core::ql::QlModule {
        let (fi, mi) = self.modules[m];
        &self.ql(fi).modules[mi as usize]
    }

    /// The module around `m`; none around a file.
    fn around(&self, m: Module) -> Option<Module> {
        let (fi, mi) = self.modules[m];
        (mi > 0).then(|| self.first[&fi] + self.module(m).parent as usize)
    }

    /// Reads every import, again while one more is followed.
    fn follow_imports(&mut self) {
        let files = Files::build(self.facts, &self.files);
        let mut count = usize::MAX;
        self.imports = vec![Vec::new(); self.modules.len()];
        for _ in 0..MAX_ROUNDS {
            let mut imports: Vec<Vec<(Vec<Module>, bool)>> =
                vec![Vec::new(); self.modules.len()];
            let mut named: Named<'a> = HashMap::new();
            let mut found = 0;
            for fi in self.files.clone() {
                let first = self.first[&fi];
                for i in &self.ql(fi).imports {
                    let from = first + i.module as usize;
                    let to = self.imported(&files, fi, from, &i.path);
                    found += to.len();
                    match &i.alias {
                        Some(a) => named.entry(from).or_default().push((
                            a.as_str(),
                            to,
                            i.private,
                        )),
                        None => imports[from].push((to, i.private)),
                    }
                }
            }
            self.holders.clear();
            for (m, name) in self.children.keys() {
                self.holders.entry(name).or_default().push(*m);
            }
            for (m, names) in &named {
                for (n, ..) in names {
                    self.holders.entry(n).or_default().push(*m);
                }
            }
            for h in self.holders.values_mut() {
                h.sort_unstable();
                h.dedup();
            }
            (self.imports, self.named) = (imports, named);
            self.reach.clear();
            self.brought.clear();
            self.meant.clear();
            self.module_memo.clear();
            if found == count {
                break;
            }
            count = found;
        }
    }

    /// The modules `import path` in `from` names: a file's (`a.b.C`), or one
    /// in scope, and then those inside it (`C::Inner`).
    fn imported(
        &mut self,
        files: &Files<'a>,
        fi: usize,
        from: Module,
        path: &'a str,
    ) -> Vec<Module> {
        let head = path.split("::").next().unwrap_or(path);
        let mut at: Vec<Module> = Vec::new();
        if !head.contains('.') {
            // A module of this file hides a file of the name.
            let mut scope = Some(from);
            while let Some(m) = scope {
                if self.module(m).params.iter().any(|p| p == head) {
                    return Vec::new();
                }
                at = self.declared(m, head, true);
                if !at.is_empty() {
                    break;
                }
                scope = self.around(m);
            }
        }
        if at.is_empty() {
            at = files
                .named(&self.facts[fi].path, head)
                .into_iter()
                .filter_map(|f| self.first.get(&f).copied())
                .collect();
        }
        if at.is_empty() && !head.contains('.') {
            at = self.module_in_scope(from, head).these().to_vec();
        }
        self.inside(at, path)
    }

    /// The modules that `m` itself declares as `name`: those of its body and
    /// its imports' `as` names. `own` admits the private ones.
    fn declared(&mut self, m: Module, name: &str, own: bool) -> Vec<Module> {
        let mut out = Vec::new();
        let children = self.children.get(&(m, name)).cloned().unwrap_or_default();
        for c in children {
            if !own && self.module(c).private {
                continue;
            }
            let meant = self.meant(c);
            add(&mut out, &meant);
        }
        for (n, to, private) in self.named.get(&m).into_iter().flatten() {
            if *n == name && (own || !private) {
                add(&mut out, to);
            }
        }
        out
    }

    /// The module `m` stands for: itself, or what its alias names.
    fn meant(&mut self, m: Module) -> Rc<Vec<Module>> {
        let Some(path) = &self.module(m).alias_of else {
            return Rc::new(vec![m]);
        };
        if let Some(found) = self.meant.get(&m) {
            return found.clone();
        }
        if self.reading.len() >= MAX_DEPTH || self.reading.contains(&m) {
            return Rc::default();
        }
        self.reading.push(m);
        let scope = self.around(m).unwrap_or(m);
        let head = path.split("::").next().unwrap_or(path);
        // `module Flow = Flow<Config>;` names one further out.
        let from = if self.module(m).name == head {
            self.around(scope)
        } else {
            Some(scope)
        };
        let found = Rc::new(match from {
            Some(from) => self.module_at(from, path),
            None => {
                let at = self.imported_named(scope, head);
                self.inside(at, path)
            }
        });
        self.reading.pop();
        self.meant.insert(m, found.clone());
        found
    }

    /// The modules the path `A::B` written in `scope` names.
    fn module_at(&mut self, scope: Module, path: &'a str) -> Vec<Module> {
        let head = path.split("::").next().unwrap_or(path);
        let at = self.module_in_scope(scope, head).these().to_vec();
        self.inside(at, path)
    }

    /// From the modules `at` the first part of `path` names, those the rest
    /// of it leads to.
    fn inside(&mut self, mut at: Vec<Module>, path: &str) -> Vec<Module> {
        for p in path.split("::").skip(1) {
            at = self.members_named(&at, p);
        }
        at
    }

    /// The modules `name` means in `scope`: the innermost module around it
    /// that declares or imports one decides.
    fn module_in_scope(&mut self, scope: Module, name: &'a str) -> Found<Module> {
        if let Some(f) = self.module_memo.get(&(scope, name)) {
            return f.clone();
        }
        let mut found = Found::These(Rc::default());
        let mut at = Some(scope);
        while let Some(m) = at {
            if self.module(m).params.iter().any(|p| p == name) {
                found = Found::Parameter;
                break;
            }
            let mut out = self.declared(m, name, true);
            if out.is_empty() {
                out = self.imported_named(m, name);
            }
            if !out.is_empty() {
                found = Found::These(Rc::new(out));
                break;
            }
            at = self.around(m);
        }
        // What is read while an alias is being read may be cut short by it.
        if self.reading.is_empty() {
            self.module_memo.insert((scope, name), found.clone());
        }
        found
    }

    /// The modules called `name` that the imports written in `m` bring.
    fn imported_named(&mut self, m: Module, name: &str) -> Vec<Module> {
        let from = self.brought(m);
        self.named_in(&from, name)
    }

    /// The modules `name` of the modules `of`, as another module sees them.
    fn members_named(&mut self, of: &[Module], name: &str) -> Vec<Module> {
        let mut out = Vec::new();
        for &m in of {
            let reach = self.reach(m);
            let these = self.named_in(&reach, name);
            add(&mut out, &these);
        }
        out
    }

    /// The modules `name` that those of `holding` declare for others.
    fn named_in(&mut self, holding: &Bits, name: &str) -> Vec<Module> {
        let holders: Vec<Module> = self
            .holders
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&h| has(holding, h))
            .collect();
        let mut out = Vec::new();
        for h in holders {
            let these = self.declared(h, name, false);
            add(&mut out, &these);
        }
        out
    }

    /// The modules whose declarations the imports written in `m` bring.
    fn brought(&mut self, m: Module) -> Rc<Bits> {
        if let Some(b) = self.brought.get(&m) {
            return b.clone();
        }
        let mut all: Bits = vec![0; self.modules.len().div_ceil(64)];
        let to: Vec<Module> = self.imports[m]
            .iter()
            .flat_map(|(to, _)| to.iter().copied())
            .collect();
        for t in to {
            for (a, r) in all.iter_mut().zip(self.reach(t).iter()) {
                *a |= r;
            }
        }
        let all = Rc::new(all);
        if self.brought.len() >= MAX_BROUGHT {
            self.brought.clear();
        }
        self.brought.insert(m, all.clone());
        all
    }

    /// The modules whose declarations `m` hands on: its own, and those of
    /// what it imports without `private`.
    fn reach(&mut self, m: Module) -> Rc<Bits> {
        if let Some(r) = self.reach.get(&m) {
            return r.clone();
        }
        let mut seen: Bits = vec![0; self.modules.len().div_ceil(64)];
        put(&mut seen, m);
        let mut todo = vec![m];
        while let Some(at) = todo.pop() {
            for (to, private) in &self.imports[at] {
                if *private {
                    continue;
                }
                for &t in to {
                    if put(&mut seen, t) {
                        todo.push(t);
                    }
                }
            }
        }
        let seen = Rc::new(seen);
        self.reach.insert(m, seen.clone());
        seen
    }

    /// What `scope` means by a name declared at `declared`: the innermost
    /// module around it that declares or imports one decides.
    fn in_scope<T: Copy + PartialEq>(
        &mut self,
        scope: Module,
        parameter: &str,
        declared: &[(Module, T, bool)],
    ) -> Found<T> {
        if declared.is_empty() {
            return Found::These(Rc::default());
        }
        let mut at = Some(scope);
        while let Some(m) = at {
            if self.module(m).params.iter().any(|p| p == parameter) {
                return Found::Parameter;
            }
            // Its own before what its imports bring.
            let mut out = Vec::new();
            for (_, what, _) in declared.iter().filter(|(h, ..)| *h == m) {
                add(&mut out, &[*what]);
            }
            if out.is_empty() {
                let brought = self.brought(m);
                for (holder, what, private) in declared {
                    if !private && has(&brought, *holder) {
                        add(&mut out, &[*what]);
                    }
                }
            }
            if !out.is_empty() {
                return Found::These(Rc::new(out));
            }
            at = self.around(m);
        }
        Found::These(Rc::default())
    }

    /// Of `declared`, what the module `of` hands on.
    fn handed_on<T: Copy + PartialEq>(
        &mut self,
        of: Module,
        declared: &[(Module, T, bool)],
    ) -> Vec<T> {
        let reach = self.reach(of);
        let mut out = Vec::new();
        for (holder, what, private) in declared {
            if !private && has(&reach, *holder) {
                add(&mut out, &[*what]);
            }
        }
        out
    }

    fn predicates_named(&self, name: &str, arity: u32) -> Vec<(Module, Def, bool)> {
        self.predicates
            .get(name)
            .into_iter()
            .flatten()
            .filter(|(_, p)| p.arity == arity)
            .map(|(m, p)| (*m, (self.modules[*m].0, p.start_byte), p.private))
            .collect()
    }

    fn classes_named(&self, name: &str) -> Vec<(Module, Class, bool)> {
        self.classes
            .get(name)
            .into_iter()
            .flatten()
            .map(|(m, c)| (*m, *c, self.class(*c).private))
            .collect()
    }

    /// The classes the type `path` written in `scope` names, an alias read
    /// as what it stands for.
    fn types(&mut self, scope: Module, path: &'a str, depth: usize) -> Rc<Vec<Class>> {
        let key = (scope, path.to_string());
        if let Some(t) = self.type_memo.get(&key) {
            return t.clone();
        }
        if depth > MAX_DEPTH {
            return Rc::default();
        }
        let found = match path.rsplit_once("::") {
            Some((module, name)) => {
                let declared = self.classes_named(name);
                let mut out = Vec::new();
                if !declared.is_empty() {
                    for m in self.module_at(scope, module) {
                        let these = self.handed_on(m, &declared);
                        add(&mut out, &these);
                    }
                }
                Rc::new(out)
            }
            None => {
                let declared = self.classes_named(path);
                self.in_scope(scope, path, &declared).these()
            }
        };
        let mut out = Vec::new();
        for &c in found.iter() {
            let class = self.class(c);
            match class.bases.first().filter(|_| class.alias) {
                Some(target) => {
                    let m = self.first[&c.0] + class.module as usize;
                    // `class Node = Node;` in a module names one further out.
                    let from = if *target == class.name {
                        self.around(m)
                    } else {
                        Some(m)
                    };
                    if let Some(from) = from {
                        let meant = self.types(from, target, depth + 1);
                        add(&mut out, &meant);
                    }
                }
                None => add(&mut out, &[c]),
            }
        }
        let out = Rc::new(out);
        self.type_memo.insert(key, out.clone());
        out
    }

    /// The classes `c` extends.
    fn bases(&mut self, c: Class) -> Vec<Class> {
        let of = self.class(c);
        let mut out = Vec::new();
        if !of.alias {
            let m = self.first[&c.0] + of.module as usize;
            for b in &of.bases {
                let these = self.types(m, b, 0);
                add(&mut out, &these);
            }
        }
        out
    }

    /// The member predicates of the types `c` is an `instanceof`.
    fn instance_member(&mut self, c: Class, name: &'a str, arity: u32) -> Rc<Vec<Def>> {
        let of = self.class(c);
        let m = self.first[&c.0] + of.module as usize;
        let mut out = Vec::new();
        for t in &of.instance_of {
            for &base in self.types(m, t, 0).iter() {
                let these = self.member(base, name, arity);
                add(&mut out, &these);
            }
        }
        Rc::new(out)
    }

    /// Every class above `c`.
    fn above(&mut self, c: Class) -> HashSet<Class> {
        let mut seen = HashSet::new();
        let mut level = vec![c];
        for _ in 0..MAX_DEPTH {
            let mut next = Vec::new();
            for c in level {
                next.extend(self.bases(c).into_iter().filter(|b| seen.insert(*b)));
            }
            level = next;
        }
        seen.remove(&c);
        seen
    }

    /// The member predicates `x.name(…)` may run for an `x` of `class`: its
    /// own, else those of its nearest bases that declare one.
    fn member(&mut self, class: Class, name: &'a str, arity: u32) -> Rc<Vec<Def>> {
        if let Some(m) = self.member_memo.get(&(class, name, arity)) {
            return m.clone();
        }
        let mut seen = HashSet::from([class]);
        let mut level = vec![class];
        let mut found: Vec<(Class, Def)> = Vec::new();
        for _ in 0..MAX_DEPTH {
            for c in &level {
                for p in self.members.get(c).into_iter().flatten() {
                    if p.name == name && p.arity == arity {
                        add(&mut found, &[(*c, (c.0, p.start_byte))]);
                    }
                }
            }
            if !found.is_empty() || level.is_empty() {
                break;
            }
            let mut next = Vec::new();
            for c in level {
                for base in self.bases(c) {
                    if seen.insert(base) {
                        next.push(base);
                    }
                }
            }
            level = next;
        }
        // Of two bases that declare it, one above the other is overridden.
        if found.len() > 1 {
            let above: HashSet<Class> =
                found.iter().flat_map(|(c, _)| self.above(*c)).collect();
            if found.iter().any(|(c, _)| !above.contains(c)) {
                found.retain(|(c, _)| !above.contains(c));
            }
        }
        let out: Vec<Def> = found.into_iter().map(|(_, d)| d).collect();
        let out = Rc::new(out);
        self.member_memo.insert((class, name, arity), out.clone());
        out
    }

    /// The predicates the call `r` names, as far as the modules say, written
    /// in the module and class `place`.
    fn callees(&mut self, place: (Module, Option<Class>), r: &'a RefRecord) -> Vec<Def> {
        let Some(arity) = r.arity.filter(|_| !r.value_ref && !r.dot_call) else {
            return Vec::new();
        };
        let (scope, class) = place;
        let hint = r.receiver_hint.as_str();
        if hint.is_empty() || hint == "this" {
            // `p()` in a class is `this.p()` where the class has one.
            if let Some(c) = class {
                let mut own = self.member(c, &r.name, arity);
                if own.is_empty() {
                    own = self.instance_member(c, &r.name, arity);
                }
                if !own.is_empty() || !hint.is_empty() {
                    return own.to_vec();
                }
            }
            return self.predicate(scope, &r.name, arity).these().to_vec();
        }
        if r.path_receiver {
            let declared = self.predicates_named(&r.name, arity);
            let mut out = Vec::new();
            if !declared.is_empty() {
                for m in self.module_at(scope, hint) {
                    let these = self.handed_on(m, &declared);
                    add(&mut out, &these);
                }
            }
            return out;
        }
        // A receiver of a written type: `Node`, `DataFlow::Node`.
        let last = hint.rsplit("::").next().unwrap_or(hint);
        if !last.starts_with(|c: char| c.is_ascii_uppercase())
            || !hint
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_:".contains(&b))
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        for &c in self.types(scope, hint, 0).iter() {
            let these = self.member(c, &r.name, arity);
            add(&mut out, &these);
        }
        out
    }

    fn predicate(&mut self, scope: Module, name: &'a str, arity: u32) -> Found<Def> {
        if let Some(f) = self.predicate_memo.get(&(scope, name, arity)) {
            return f.clone();
        }
        let declared = self.predicates_named(name, arity);
        let found = self.in_scope(scope, &format!("{name}/{arity}"), &declared);
        self.predicate_memo
            .insert((scope, name, arity), found.clone());
        found
    }

    /// The innermost module and class around each reference of a file.
    fn places(&self, fi: usize) -> Vec<(Module, Option<Class>)> {
        let first = self.first[&fi];
        let ql = self.ql(fi);
        let refs = &self.facts[fi].references;
        // Modules and classes hold one another whole, so those around a byte
        // are a stack of the ones opened and not yet closed before it.
        let mut opens: Vec<(u32, u32, (Module, Option<Class>))> = Vec::new();
        for (mi, m) in ql.modules.iter().enumerate().skip(1) {
            opens.push((m.start_byte, m.end_byte, (first + mi, None)));
        }
        for (ci, c) in ql.classes.iter().enumerate() {
            let place = (first + c.module as usize, Some((fi, ci as u32)));
            opens.push((c.start_byte, c.end_byte, place));
        }
        opens.sort_by_key(|(start, end, _)| (*start, std::cmp::Reverse(*end)));
        let mut order: Vec<usize> = (0..refs.len()).collect();
        order.sort_by_key(|&i| refs[i].site_byte);
        let mut out = vec![(first, None); refs.len()];
        let mut around: Vec<(u32, (Module, Option<Class>))> = Vec::new();
        let mut next = opens.into_iter().peekable();
        for i in order {
            let at = refs[i].site_byte;
            while let Some((_, end, place)) = next.next_if(|(start, ..)| *start <= at) {
                around.push((end, place));
            }
            while around.last().is_some_and(|(end, _)| *end <= at) {
                around.pop();
            }
            if let Some((_, place)) = around.last() {
                out[i] = *place;
            }
        }
        out
    }
}

/// The QL files by name, for the imports.
struct Files<'a> {
    by_path: HashMap<&'a Path, usize>,
    by_name: HashMap<&'a std::ffi::OsStr, Vec<&'a FileFacts>>,
    index: HashMap<FileId, usize>,
    root_len: usize,
    modules: HashSet<&'a str>,
}

impl<'a> Files<'a> {
    fn build(facts: &'a [FileFacts], files: &[usize]) -> Self {
        let mut by_name: HashMap<_, Vec<&FileFacts>> = HashMap::new();
        for &i in files {
            if let Some(n) = facts[i].path.file_name() {
                by_name.entry(n).or_default().push(&facts[i]);
            }
        }
        let paths = || files.iter().map(|&i| facts[i].path.as_path());
        Files {
            by_path: paths().zip(files.iter().copied()).collect(),
            by_name,
            index: files.iter().map(|&i| (facts[i].file, i)).collect(),
            root_len: crate::cross_file::shared_root(paths()),
            modules: files
                .iter()
                .flat_map(|&i| facts[i].packages.iter().map(String::as_str))
                .collect(),
        }
    }

    /// The files the import of `a.b.C` in the file `from` names.
    fn named(&self, from: &Path, module: &str) -> Vec<usize> {
        let path = format!("{}.qll", module.replace('.', "/"));
        let beside = from.parent().unwrap_or(Path::new("")).join(&path);
        if let Some(&i) = self.by_path.get(beside.as_path()) {
            return vec![i];
        }
        let candidates = Path::new(&path)
            .file_name()
            .and_then(|n| self.by_name.get(n))
            .map_or(&[][..], Vec::as_slice);
        crate::cross_file::ql_pack_files(
            from,
            &path,
            candidates,
            self.root_len,
            &self.modules,
        )
        .into_iter()
        .filter_map(|f| self.index.get(&f.file).copied())
        .collect()
    }
}
