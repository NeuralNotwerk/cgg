//! Solidity calls by declared type.
//!
//! Every value of a Solidity program has a written type, so what a call
//! reaches can be read from the declarations: a cast (`IERC20(a).f()`), a
//! mapping's or an array's element (`m[k].f()`), a struct's field, a call's
//! result, a library function attached by `using L for T`, the next base in
//! the inheritance order (`super.f()`), a name an import gives another
//! (`import {A as B}`). [`settle`] reads the files of the tree together and
//! puts the answer on the reference ([`FileFacts::ns_calls`], or
//! [`FileFacts::dep_receivers`] for a type of a package outside the tree).
//!
//! A call through a contract or an interface names the function that type
//! declares or inherits, never an implementation. Overloads are told apart
//! by argument count, then by type where a type is certain. A value whose
//! type cannot be settled leaves its call as it was.

use cgg_core::FileFacts;
use cgg_core::facts::{NsCall, RefRecord};
use cgg_core::ids::FileId;
use cgg_core::solidity::{
    SolExpr, SolFunction, SolFunctionKind, SolType, SolUse, SolidityFacts,
};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};

/// Settles the calls of every Solidity file. A no-op without one.
pub fn settle(facts: &mut [FileFacts]) {
    if !facts.iter().any(|f| f.solidity.is_some()) {
        return;
    }
    let answers: Vec<(usize, Answers)> = {
        let world = World::build(facts);
        world
            .files
            .par_iter()
            .enumerate()
            .map(|(i, f)| (f.at, Eval::new(&world, i).run(&facts[f.at])))
            .collect()
    };
    for (at, found) in answers {
        let f = &mut facts[at];
        for (ri, a) in found.sites {
            match a {
                Answer::To(call) => {
                    f.ns_calls.insert(ri, call);
                }
                Answer::Outside(path) => {
                    f.dep_receivers.insert(ri, path);
                }
            }
        }
        for (r, call) in found.values {
            f.ns_calls.insert(f.references.len(), call);
            f.references.push(r);
        }
    }
}

enum Answer {
    To(NsCall),
    /// A function of a package outside the tree, by the import's path.
    Outside(String),
}

#[derive(Default)]
struct Answers {
    sites: Vec<(usize, Answer)>,
    values: Vec<(RefRecord, NsCall)>,
}

/// A declaration: a file of [`World::files`] and an index in its facts, or
/// a contract of [`World::contracts`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ent {
    Contract(usize),
    Function(usize, u32),
    Var(usize, u32),
    Struct(usize, u32),
    Name(usize, u32),
}

/// Where an import leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    /// A file, and whether another could be meant.
    File(usize, bool),
    /// A package the tree does not hold.
    Outside,
    /// Not known: a relative path to no file.
    Open,
}

struct File<'a> {
    /// The index in the run's facts.
    at: usize,
    id: FileId,
    sol: &'a SolidityFacts,
    first_contract: usize,
    globals: HashMap<&'a str, Vec<Ent>>,
    imports: Vec<Target>,
}

struct Contract<'a> {
    file: usize,
    name: &'a str,
    members: HashMap<&'a str, Vec<Ent>>,
    /// The contract and its bases, most derived first.
    order: Vec<usize>,
    /// Every base is in the tree.
    complete: bool,
    /// A base was found by its name alone.
    doubt: bool,
}

struct World<'a> {
    files: Vec<File<'a>>,
    contracts: Vec<Contract<'a>>,
    by_name: HashMap<&'a str, Vec<usize>>,
}

/// What a name leads to at the level of a file.
#[derive(Default)]
struct Found<'a> {
    ents: Vec<Ent>,
    module: Option<usize>,
    doubt: bool,
    /// The import it comes from is of a package outside the tree.
    outside: Option<&'a str>,
}

impl Found<'_> {
    fn is_empty(&self) -> bool {
        self.ents.is_empty() && self.module.is_none() && self.outside.is_none()
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Ty {
    Unknown,
    Elem(String),
    Number,
    HexNumber,
    Text,
    HexText,
    Contract(usize),
    Struct(usize, u32),
    /// An enum or a value type.
    Named(usize, u32),
    /// A type an import takes from outside the tree: the path, the name.
    Outside(String, String),
    Array(Box<Ty>),
    Map(Box<Ty>),
    /// A function that is no definition of the tree, by what it returns: a
    /// function-typed value, a built-in.
    Returns(Vec<Ty>),
    /// A public state variable read through its contract.
    Getter(Box<Ty>),
    Tuple(Vec<Ty>),
    /// A type used as an expression.
    Meta(Box<Ty>),
    /// `type(T)`.
    TypeInfo(Box<Ty>),
    Module(usize),
    OutsideModule(String),
    Super(usize),
    Functions(Box<Set>),
    /// `msg`, `block`, `tx`, `abi`.
    Magic(&'static str),
    AbiDecode,
    /// A function of a package outside the tree.
    OutsideFunction(String),
    /// The type is known and has no such member.
    Absent,
    /// An event or an error.
    Opaque,
}

/// The functions a name can mean, before the arguments choose.
#[derive(Clone, Debug, PartialEq)]
struct Set {
    own: Vec<(usize, u32)>,
    /// Those a `using` attaches, called with the receiver first.
    attached: Vec<(usize, u32)>,
    receiver: Ty,
}

fn elem(name: &str) -> Ty {
    Ty::Elem(name.to_string())
}

impl<'a> World<'a> {
    fn build(facts: &'a [FileFacts]) -> Self {
        let mut files: Vec<File<'a>> = Vec::new();
        let mut contracts: Vec<Contract<'a>> = Vec::new();
        for (at, f) in facts.iter().enumerate() {
            let Some(sol) = f.solidity.as_deref() else {
                continue;
            };
            let first = contracts.len();
            let file = files.len();
            for c in &sol.contracts {
                contracts.push(Contract {
                    file,
                    name: &c.name,
                    members: HashMap::new(),
                    order: Vec::new(),
                    complete: true,
                    doubt: false,
                });
            }
            let mut globals: HashMap<&'a str, Vec<Ent>> = HashMap::new();
            for (i, c) in sol.contracts.iter().enumerate() {
                globals
                    .entry(&c.name)
                    .or_default()
                    .push(Ent::Contract(first + i));
            }
            let mut declare = |owner: Option<u32>, name: &'a str, e: Ent| {
                match owner {
                    Some(o) => &mut contracts[first + o as usize].members,
                    None => &mut globals,
                }
                .entry(name)
                .or_default()
                .push(e);
            };
            for (i, x) in sol.functions.iter().enumerate() {
                declare(x.owner, &x.name, Ent::Function(file, i as u32));
            }
            for (i, x) in sol.vars.iter().enumerate() {
                declare(x.owner, &x.name, Ent::Var(file, i as u32));
            }
            for (i, x) in sol.structs.iter().enumerate() {
                declare(x.owner, &x.name, Ent::Struct(file, i as u32));
            }
            for (i, x) in sol.names.iter().enumerate() {
                declare(x.owner, &x.name, Ent::Name(file, i as u32));
            }
            files.push(File {
                at,
                id: f.file,
                sol,
                first_contract: first,
                globals,
                imports: Vec::new(),
            });
        }
        let imports = Paths::new(facts, &files).imports(&files);
        for (f, i) in files.iter_mut().zip(imports) {
            f.imports = i;
        }
        let mut by_name: HashMap<&'a str, Vec<usize>> = HashMap::new();
        for (i, c) in contracts.iter().enumerate() {
            by_name.entry(c.name).or_default().push(i);
        }
        let mut world = World {
            files,
            contracts,
            by_name,
        };
        let mut orders: Vec<Option<Order>> = vec![None; world.contracts.len()];
        for c in 0..world.contracts.len() {
            world.order_of(c, &mut orders, &mut Vec::new());
        }
        for (c, o) in world.contracts.iter_mut().zip(orders) {
            if let Some(o) = o {
                (c.order, c.complete, c.doubt) = (o.order, o.complete, o.doubt);
            }
        }
        world
    }

    /// The inheritance order of `c` (C3 over the bases from the last
    /// written to the first, as Solidity reads them).
    fn order_of(
        &self,
        c: usize,
        done: &mut Vec<Option<Order>>,
        doing: &mut Vec<usize>,
    ) -> Order {
        if let Some(o) = &done[c] {
            return o.clone();
        }
        let mut out = Order {
            order: vec![c],
            complete: true,
            doubt: false,
        };
        // A contract cannot inherit itself; a real tree is nowhere as deep.
        if doing.contains(&c) || doing.len() > 200 {
            out.complete = false;
            return out;
        }
        doing.push(c);
        let me = &self.contracts[c];
        let file = &self.files[me.file];
        let bases = &file.sol.contracts[c - file.first_contract].bases;
        let mut direct = Vec::new();
        let mut lists: Vec<VecDeque<usize>> = Vec::new();
        for b in bases.iter().rev() {
            let found = self.path(me.file, None, b);
            match found.ents.as_slice() {
                [Ent::Contract(b)] => {
                    let o = self.order_of(*b, done, doing);
                    out.complete &= o.complete;
                    out.doubt |= o.doubt || found.doubt;
                    lists.push(o.order.into());
                    direct.push(*b);
                }
                _ => out.complete = false,
            }
        }
        doing.pop();
        lists.push(direct.into());
        loop {
            lists.retain(|l| !l.is_empty());
            let Some(first) = lists.first().map(|l| l[0]) else {
                break;
            };
            let next = lists
                .iter()
                .map(|l| l[0])
                .find(|h| !lists.iter().any(|l| l.iter().skip(1).any(|x| x == h)))
                .unwrap_or(first);
            for l in &mut lists {
                l.retain(|x| *x != next);
            }
            if !out.order.contains(&next) {
                out.order.push(next);
            }
        }
        done[c] = Some(out.clone());
        out
    }

    /// What `name` means at the level of `file`: its own declarations and
    /// what its imports bring in.
    fn global(&self, file: usize, name: &str) -> Found<'a> {
        let mut out = Found::default();
        self.global_into(file, name, &mut HashSet::new(), &mut out);
        if out.is_empty()
            && let Some([one]) = self.by_name.get(name).map(Vec::as_slice)
        {
            // Nothing brings the name in: the tree's one contract of it.
            out.ents.push(Ent::Contract(*one));
            out.doubt = true;
        }
        out
    }

    fn global_into(
        &self,
        file: usize,
        name: &str,
        seen: &mut HashSet<(usize, String)>,
        out: &mut Found<'a>,
    ) {
        if !seen.insert((file, name.to_string())) {
            return;
        }
        let f = &self.files[file];
        let mut functions_only = true;
        for e in f.globals.get(name).into_iter().flatten() {
            functions_only &= matches!(e, Ent::Function(..));
            if !out.ents.contains(e) {
                out.ents.push(*e);
            }
        }
        if !functions_only {
            return;
        }
        for (i, target) in f.sol.imports.iter().zip(&f.imports) {
            if !i.alias.is_empty() {
                if i.alias == name {
                    match target {
                        Target::File(t, doubt) => {
                            out.module = Some(*t);
                            out.doubt |= doubt;
                        }
                        Target::Outside => out.outside = Some(&i.path),
                        Target::Open => {}
                    }
                }
                continue;
            }
            let named: Vec<&str> = if i.names.is_empty() {
                vec![name]
            } else {
                i.names
                    .iter()
                    .filter(|(_, here)| here == name)
                    .map(|(there, _)| there.as_str())
                    .collect()
            };
            for there in named {
                match target {
                    Target::File(t, doubt) => {
                        let before = out.ents.len();
                        self.global_into(*t, there, seen, out);
                        out.doubt |= *doubt && out.ents.len() > before;
                    }
                    // `import "@pkg/IERC20.sol"` is where `IERC20` is from.
                    Target::Outside
                        if !i.names.is_empty()
                            || file_stem(&i.path) == there && out.ents.is_empty() =>
                    {
                        out.outside = Some(&i.path);
                    }
                    _ => {}
                }
            }
        }
        if !out.ents.is_empty() {
            out.outside = None;
        }
    }

    /// What a dotted path of declarations means in `file`, read inside
    /// `within` when that is a contract.
    fn path(&self, file: usize, within: Option<usize>, path: &str) -> Found<'a> {
        let mut parts = path.split('.').map(str::trim);
        let Some(first) = parts.next() else {
            return Found::default();
        };
        let mut found = Found::default();
        if let Some(c) = within {
            found.ents = self.declared_in(c, first);
        }
        if found.ents.is_empty() {
            found = self.global(file, first);
        }
        for p in parts {
            if found.outside.is_some() {
                return found;
            }
            let doubt = found.doubt;
            found = match (found.module, found.ents.as_slice()) {
                (Some(m), _) => self.global(m, p),
                (None, [Ent::Contract(c)]) => Found {
                    ents: self.declared_in(*c, p),
                    ..Found::default()
                },
                _ => return Found::default(),
            };
            found.doubt |= doubt;
        }
        found
    }

    /// The declarations of `name` in the first contract of `c`'s order that
    /// has any. While the orders are being computed, `c` alone.
    fn declared_in(&self, c: usize, name: &str) -> Vec<Ent> {
        let me = &self.contracts[c];
        let own = [c];
        let order = if me.order.is_empty() {
            &own[..]
        } else {
            &me.order[..]
        };
        order
            .iter()
            .find_map(|o| self.contracts[*o].members.get(name))
            .cloned()
            .unwrap_or_default()
    }

    fn function(&self, (file, at): (usize, u32)) -> &'a SolFunction {
        &self.files[file].sol.functions[at as usize]
    }

    fn owner(&self, file: usize, owner: Option<u32>) -> Option<usize> {
        owner.map(|o| self.files[file].first_contract + o as usize)
    }

    fn owner_of(&self, f: (usize, u32)) -> Option<usize> {
        self.owner(f.0, self.function(f).owner)
    }

    /// A type written in `file` inside `within`, and whether a name in it
    /// was guessed.
    fn resolve(&self, file: usize, within: Option<usize>, ty: &SolType) -> (Ty, bool) {
        match ty {
            SolType::Elem(e) => (elem(e), false),
            SolType::Unknown => (Ty::Unknown, false),
            SolType::Array(t) => {
                let (t, d) = self.resolve(file, within, t);
                (Ty::Array(Box::new(t)), d)
            }
            SolType::Map(t) => {
                let (t, d) = self.resolve(file, within, t);
                (Ty::Map(Box::new(t)), d)
            }
            SolType::Func(r) => {
                let r: Vec<_> = r.iter().map(|t| self.resolve(file, within, t)).collect();
                let doubt = r.iter().any(|t| t.1);
                (Ty::Returns(r.into_iter().map(|t| t.0).collect()), doubt)
            }
            SolType::Named(name) => {
                let found = self.path(file, within, name);
                if let Some(p) = found.outside {
                    return (Ty::Outside(p.to_string(), last(name).to_string()), false);
                }
                let ty = match found.ents.as_slice() {
                    [Ent::Contract(c)] => Ty::Contract(*c),
                    [Ent::Struct(f, i)] => Ty::Struct(*f, *i),
                    [Ent::Name(f, i)]
                        if self.files[*f].sol.names[*i as usize].is_type =>
                    {
                        Ty::Named(*f, *i)
                    }
                    _ => Ty::Unknown,
                };
                (ty, found.doubt)
            }
        }
    }
}

#[derive(Clone)]
struct Order {
    order: Vec<usize>,
    complete: bool,
    doubt: bool,
}

fn last(path: &str) -> &str {
    path.rsplit('.').next().unwrap_or(path)
}

fn file_stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.strip_suffix(".sol").unwrap_or(name)
}

/// The Solidity files of the tree by path, for what an import names.
struct Paths<'a> {
    segments: Vec<Vec<&'a str>>,
    by_path: HashMap<Vec<&'a str>, usize>,
    by_file: HashMap<&'a str, Vec<usize>>,
}

impl<'a> Paths<'a> {
    fn new(facts: &'a [FileFacts], files: &[File<'a>]) -> Self {
        let mut out = Paths {
            segments: Vec::new(),
            by_path: HashMap::new(),
            by_file: HashMap::new(),
        };
        for (i, f) in files.iter().enumerate() {
            let f = &facts[f.at];
            let path = if f.tree_path.is_empty() {
                f.path.to_str().unwrap_or("")
            } else {
                &f.tree_path
            };
            let segments: Vec<&str> = path
                .split(['/', '\\'])
                .filter(|s| !s.is_empty() && *s != ".")
                .collect();
            if let Some(name) = segments.last() {
                out.by_file.entry(name).or_default().push(i);
            }
            out.by_path.entry(segments.clone()).or_insert(i);
            out.segments.push(segments);
        }
        out
    }

    fn imports(&self, files: &[File<'a>]) -> Vec<Vec<Target>> {
        files
            .iter()
            .enumerate()
            .map(|(i, f)| {
                f.sol
                    .imports
                    .iter()
                    .map(|m| self.target(i, &m.path))
                    .collect()
            })
            .collect()
    }

    /// The file `path` names in the file `from`. A path that is not
    /// relative starts at a root or at a remapped prefix, neither of which
    /// the sources state: it is the file whose path ends as it does.
    fn target(&self, from: usize, path: &str) -> Target {
        let here = &self.segments[from];
        if path.starts_with('.') {
            let mut at: Vec<&str> = here[..here.len().saturating_sub(1)].to_vec();
            for s in path.split('/') {
                match s {
                    "" | "." => {}
                    ".." => {
                        if at.pop().is_none() {
                            return Target::Open;
                        }
                    }
                    s => at.push(s),
                }
            }
            return match self.by_path.get(&at) {
                Some(f) => Target::File(*f, false),
                None => Target::Open,
            };
        }
        let want: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let Some(candidates) = want.last().and_then(|n| self.by_file.get(n)) else {
            return Target::Outside;
        };
        let package = want[0].trim_start_matches('@');
        let mut best: Option<(usize, usize)> = None;
        let mut found: Vec<usize> = Vec::new();
        for c in candidates {
            let have = &self.segments[*c];
            let tail = common(have.iter().rev(), want.iter().rev());
            // The package's name on the way there (`lib/forge-std/src/`).
            let named = package.len() > 2
                && have[..have.len() - tail]
                    .iter()
                    .any(|s| s.contains(package));
            let good = tail + 1 >= want.len() && (tail > 1 || want.len() == 1)
                || named
                || tail > 1
                || want.len() == 2;
            if !good {
                continue;
            }
            // The longest shared tail, then the nearest.
            let rank = (tail + usize::from(named), common(have.iter(), here.iter()));
            match best {
                Some(b) if rank < b => {}
                Some(b) if rank == b => found.push(*c),
                _ => {
                    best = Some(rank);
                    found = vec![*c];
                }
            }
        }
        let Some(one) = found.first() else {
            return Target::Outside;
        };
        let have = &self.segments[*one];
        let tail = common(have.iter().rev(), want.iter().rev());
        let named = package.len() > 2
            && have[..have.len() - tail]
                .iter()
                .any(|s| s.contains(package));
        let sure = found.len() == 1
            && (named || tail + 1 >= want.len() && (tail > 1 || want.len() == 1));
        Target::File(*one, !sure)
    }
}

fn common<T: PartialEq>(a: impl Iterator<Item = T>, b: impl Iterator<Item = T>) -> usize {
    a.zip(b).take_while(|(a, b)| a == b).count()
}

/// Reads the expressions of one file.
struct Eval<'w, 'a> {
    w: &'w World<'a>,
    file: usize,
    sol: &'a SolidityFacts,
    locals: HashMap<&'a str, Vec<usize>>,
    types: Vec<Option<(Ty, bool)>>,
    /// What each call expression calls.
    calls: HashMap<u32, Called>,
    /// The parameter types of the functions compared so far.
    params: HashMap<(usize, u32), Vec<Ty>>,
}

#[derive(Clone)]
enum Called {
    To(Vec<(usize, u32)>, bool),
    /// Nothing the tree defines.
    Nothing,
    Outside(String),
}

/// What a contract's order holds under a name.
enum Hit {
    Functions(Vec<(usize, u32)>),
    Other(Ent),
    None,
}

/// The functions `using` attaches to a type under a name.
#[derive(Default)]
struct Attached {
    functions: Vec<(usize, u32)>,
    doubt: bool,
    /// A library outside the tree may hold it.
    outside: Option<String>,
    /// A `using` could not be read whole.
    unsure: bool,
}

impl<'w, 'a> Eval<'w, 'a> {
    fn new(w: &'w World<'a>, file: usize) -> Self {
        let sol = w.files[file].sol;
        let mut locals: HashMap<&'a str, Vec<usize>> = HashMap::new();
        for (i, l) in sol.locals.iter().enumerate() {
            locals.entry(&l.name).or_default().push(i);
        }
        Eval {
            w,
            file,
            sol,
            locals,
            types: vec![None; sol.exprs.len()],
            calls: HashMap::new(),
            params: HashMap::new(),
        }
    }

    fn run(mut self, facts: &FileFacts) -> Answers {
        let mut out = Answers::default();
        let mut at: HashMap<(u32, &str), VecDeque<usize>> = HashMap::new();
        for (ri, r) in facts.references.iter().enumerate() {
            at.entry((r.site_byte, r.name.as_str()))
                .or_default()
                .push_back(ri);
        }
        for s in &self.sol.sites {
            let Some(ri) = at
                .get_mut(&(s.site_byte, s.name.as_str()))
                .and_then(VecDeque::pop_front)
            else {
                continue;
            };
            let called = match &s.what {
                SolUse::Call(e) => {
                    self.eval(*e);
                    self.calls.get(e).cloned()
                }
                SolUse::BaseConstructor(path) => self.base_constructor(path),
                SolUse::Modifier(path) => self.modifier(path, s.site_byte),
                SolUse::Yul(start) => {
                    let call = NsCall::new(
                        s.name.clone(),
                        vec![(self.w.files[self.file].id, *start)],
                    );
                    out.sites.push((ri, Answer::To(call)));
                    continue;
                }
            };
            let answer = match called {
                None => continue,
                Some(Called::To(defs, doubt)) => Answer::To(self.call(&defs, doubt)),
                Some(Called::Nothing) => {
                    let r = &facts.references[ri];
                    let on = if r.receiver_hint.is_empty() {
                        self.contract_at(r.site_byte)
                            .map_or("", |c| self.w.contracts[c].name)
                    } else {
                        r.receiver_hint.as_str()
                    };
                    Answer::To(NsCall::new(format!("{on}.{}", r.name), Vec::new()))
                }
                Some(Called::Outside(path)) => Answer::Outside(path),
            };
            out.sites.push((ri, answer));
        }
        for v in &self.sol.values {
            let (Ty::Functions(set), doubt) = self.eval(v.expr) else {
                continue;
            };
            if set.own.is_empty() {
                continue;
            }
            let r = RefRecord {
                name: self.w.function(set.own[0]).name.clone(),
                site_line: v.site_line,
                site_byte: v.site_byte,
                value_ref: true,
                ..Default::default()
            };
            let call = self.call(&set.own, doubt);
            out.values.push((r, call));
        }
        out
    }

    fn call(&self, defs: &[(usize, u32)], doubtful: bool) -> NsCall {
        let name = defs.first().map_or(String::new(), |d| {
            let f = self.w.function(*d);
            match self.w.owner_of(*d) {
                Some(c) => format!("{}.{}", self.w.contracts[c].name, f.name),
                None => f.name.clone(),
            }
        });
        NsCall {
            qn: name,
            defs: defs
                .iter()
                .map(|d| (self.w.files[d.0].id, self.w.function(*d).start_byte))
                .collect(),
            doubtful,
        }
    }

    fn contract_at(&self, byte: u32) -> Option<usize> {
        let cs = &self.sol.contracts;
        let i = cs
            .partition_point(|c| c.start_byte <= byte)
            .checked_sub(1)?;
        (byte < cs[i].end_byte).then(|| self.w.files[self.file].first_contract + i)
    }

    fn constructor_of(&self, c: usize) -> Option<(usize, u32)> {
        let members = &self.w.contracts[c].members;
        members.get("constructor")?.iter().find_map(|e| match e {
            Ent::Function(f, i)
                if self.w.function((*f, *i)).kind == SolFunctionKind::Constructor =>
            {
                Some((*f, *i))
            }
            _ => None,
        })
    }

    /// The call of contract `c`'s constructor; one with none runs nothing.
    fn constructs(&self, c: usize, doubt: bool) -> Called {
        match self.constructor_of(c) {
            Some(f) => Called::To(vec![f], doubt),
            None => Called::Nothing,
        }
    }

    fn base_constructor(&self, path: &str) -> Option<Called> {
        let found = self.w.path(self.file, None, path);
        if let Some(p) = found.outside {
            return Some(Called::Outside(p.to_string()));
        }
        match found.ents.as_slice() {
            [Ent::Contract(c)] => Some(self.constructs(*c, found.doubt)),
            _ => None,
        }
    }

    fn modifier(&self, path: &str, byte: u32) -> Option<Called> {
        let here = self.contract_at(byte)?;
        let (on, name) = match path.rsplit_once('.') {
            Some((on, name)) => (Some(on), name),
            None => (None, path),
        };
        let (from, mut doubt) = match on {
            None => (here, false),
            Some(on) => {
                let found = self.w.path(self.file, Some(here), on);
                match found.ents.as_slice() {
                    [Ent::Contract(c)] => (*c, found.doubt),
                    _ => return self.base_constructor(path),
                }
            }
        };
        let c = &self.w.contracts[from];
        for o in &c.order {
            let members = self.w.contracts[*o].members.get(name);
            for e in members.into_iter().flatten() {
                if let Ent::Function(f, i) = e
                    && self.w.function((*f, *i)).kind == SolFunctionKind::Modifier
                {
                    doubt |= c.doubt && *o != here;
                    return Some(Called::To(vec![(*f, *i)], doubt));
                }
            }
        }
        // `constructor() Grandparent(1)`: a base further up.
        self.base_constructor(path)
            .filter(|_| !path.is_empty() && c.complete)
    }

    fn eval(&mut self, i: u32) -> (Ty, bool) {
        let at = i as usize;
        if let Some(t) = &self.types[at] {
            return t.clone();
        }
        // A `var` typed by an expression that names it.
        self.types[at] = Some((Ty::Unknown, false));
        let t = self.read(i);
        self.types[at] = Some(t.clone());
        t
    }

    fn read(&mut self, i: u32) -> (Ty, bool) {
        let sol = self.sol;
        let (byte, e) = &sol.exprs[i as usize];
        let known = |t: Ty| (t, false);
        match e {
            SolExpr::Name(n) => self.name(n, *byte),
            SolExpr::Member(on, n) => {
                let (t, d) = self.eval(*on);
                let (m, more) = self.member(t, n, *byte);
                (m, d || more)
            }
            SolExpr::Call {
                callee,
                args,
                names,
            } => self.call_of(i, *callee, args, names, *byte),
            SolExpr::Index(on) => {
                let (t, d) = self.eval(*on);
                let t = match t {
                    Ty::Array(t) | Ty::Map(t) => *t,
                    Ty::Elem(_) => elem("bytes1"),
                    Ty::Meta(t) => Ty::Meta(Box::new(Ty::Array(t))),
                    _ => Ty::Unknown,
                };
                (t, d)
            }
            SolExpr::New(_) | SolExpr::Unknown => known(Ty::Unknown),
            SolExpr::MetaType(t) => {
                let (t, d) = self.here(t, *byte);
                (Ty::TypeInfo(Box::new(t)), d)
            }
            SolExpr::TypeName(t) => {
                let (t, d) = self.here(t, *byte);
                (Ty::Meta(Box::new(t)), d)
            }
            SolExpr::Value(t) => self.here(t, *byte),
            SolExpr::Number => known(Ty::Number),
            SolExpr::HexNumber => known(Ty::HexNumber),
            SolExpr::Text => known(Ty::Text),
            SolExpr::HexText => known(Ty::HexText),
            SolExpr::Either(a, b) => {
                let ((a, da), (b, db)) = (self.eval(*a), self.eval(*b));
                (either(a, b), da || db)
            }
            SolExpr::Tuple(parts) => {
                let mut doubt = false;
                let parts = parts
                    .iter()
                    .map(|p| {
                        let (t, d) = p.map_or((Ty::Unknown, false), |p| self.eval(p));
                        doubt |= d;
                        t
                    })
                    .collect();
                (Ty::Tuple(parts), doubt)
            }
        }
    }

    /// A type written at `byte` of the file.
    fn here(&self, t: &SolType, byte: u32) -> (Ty, bool) {
        self.w.resolve(self.file, self.contract_at(byte), t)
    }

    fn name(&mut self, name: &str, byte: u32) -> (Ty, bool) {
        let here = self.contract_at(byte);
        if let Some(c) = here {
            match name {
                "this" => return (Ty::Contract(c), false),
                "super" => return (Ty::Super(c), false),
                _ => {}
            }
        }
        let sol = self.sol;
        let local = self.locals.get(name).and_then(|ls| {
            ls.iter()
                .map(|l| &sol.locals[*l])
                .filter(|l| l.start_byte <= byte && byte < l.end_byte)
                .max_by_key(|l| l.start_byte)
        });
        if let Some(l) = local {
            return match l.init {
                None => self.here(&l.ty, byte),
                Some((e, at)) => {
                    let (t, d) = self.eval(e);
                    let t = match (t, at) {
                        (Ty::Tuple(ts), Some(at)) => {
                            ts.get(at as usize).cloned().unwrap_or(Ty::Unknown)
                        }
                        // The smallest type a number fits, before 0.5.
                        (Ty::Number | Ty::HexNumber, _) => Ty::Unknown,
                        (t, None) => t,
                        _ => Ty::Unknown,
                    };
                    (t, d)
                }
            };
        }
        if let Some(c) = here {
            let order = self.w.contracts[c].order.clone();
            let guessed = self.w.contracts[c].doubt;
            match self.in_order(&order, name, here) {
                Hit::Functions(own) => {
                    let doubt =
                        guessed && own.iter().any(|f| self.w.owner_of(*f) != Some(c));
                    return (set(own), doubt);
                }
                Hit::Other(e) => return self.entity(&[e], guessed),
                Hit::None => {}
            }
        }
        let found = self.w.global(self.file, name);
        if let Some(m) = found.module {
            return (Ty::Module(m), found.doubt);
        }
        if let Some(p) = found.outside {
            // Whether it is a type or a package's alias, the path tells.
            let aliased = sol.imports.iter().any(|i| i.alias == name);
            let t = if aliased {
                Ty::OutsideModule(p.to_string())
            } else {
                Ty::Meta(Box::new(Ty::Outside(p.to_string(), name.to_string())))
            };
            return (t, false);
        }
        if !found.ents.is_empty() {
            return self.entity(&found.ents, found.doubt);
        }
        let t = match name {
            "msg" => Ty::Magic("msg"),
            "block" => Ty::Magic("block"),
            "tx" => Ty::Magic("tx"),
            "abi" => Ty::Magic("abi"),
            "now" => elem("uint256"),
            "keccak256" | "sha256" | "sha3" | "blockhash" => {
                Ty::Returns(vec![elem("bytes32")])
            }
            "ripemd160" => Ty::Returns(vec![elem("bytes20")]),
            "ecrecover" => Ty::Returns(vec![elem("address")]),
            "addmod" | "mulmod" | "gasleft" => Ty::Returns(vec![elem("uint256")]),
            _ => Ty::Unknown,
        };
        (t, false)
    }

    /// What declarations mean as an expression.
    fn entity(&mut self, ents: &[Ent], doubt: bool) -> (Ty, bool) {
        let functions: Vec<(usize, u32)> = ents
            .iter()
            .filter_map(|e| match e {
                Ent::Function(f, i)
                    if self.w.function((*f, *i)).kind == SolFunctionKind::Function =>
                {
                    Some((*f, *i))
                }
                _ => None,
            })
            .collect();
        if !functions.is_empty() {
            return (set(functions), doubt);
        }
        let [one] = ents else {
            return (Ty::Unknown, doubt);
        };
        match one {
            Ent::Contract(c) => (Ty::Meta(Box::new(Ty::Contract(*c))), doubt),
            Ent::Struct(f, i) => (Ty::Meta(Box::new(Ty::Struct(*f, *i))), doubt),
            Ent::Name(f, i) => {
                if self.w.files[*f].sol.names[*i as usize].is_type {
                    (Ty::Meta(Box::new(Ty::Named(*f, *i))), doubt)
                } else {
                    (Ty::Opaque, doubt)
                }
            }
            Ent::Var(f, i) => {
                let v = &self.w.files[*f].sol.vars[*i as usize];
                let (t, d) = self.w.resolve(*f, self.w.owner(*f, v.owner), &v.ty);
                (t, d || doubt)
            }
            Ent::Function(..) => (Ty::Unknown, doubt),
        }
    }

    /// What `name` is in the contracts of `order`, most derived first: a
    /// function's overloads are gathered over all of them, one that a more
    /// derived contract overrides left out. A private one is seen by its
    /// own contract, `viewer`, alone.
    fn in_order(&mut self, order: &[usize], name: &str, viewer: Option<usize>) -> Hit {
        let mut functions: Vec<(usize, u32)> = Vec::new();
        for c in order {
            let w = self.w;
            for e in w.contracts[*c].members.get(name).into_iter().flatten() {
                let Ent::Function(f, i) = e else {
                    if functions.is_empty() {
                        return Hit::Other(*e);
                    }
                    continue;
                };
                let one = w.function((*f, *i));
                if one.kind != SolFunctionKind::Function
                    || one.private && viewer != Some(*c)
                {
                    continue;
                }
                let overridden = functions.iter().any(|g| {
                    self.w.owner_of(*g) != Some(*c) && self.same_signature(*g, (*f, *i))
                });
                if !overridden {
                    functions.push((*f, *i));
                }
            }
        }
        if functions.is_empty() {
            Hit::None
        } else {
            Hit::Functions(functions)
        }
    }

    fn params_of(&mut self, f: (usize, u32)) -> Vec<Ty> {
        if let Some(p) = self.params.get(&f) {
            return p.clone();
        }
        let within = self.w.owner_of(f);
        let p: Vec<Ty> = self
            .w
            .function(f)
            .params
            .iter()
            .map(|(_, t)| self.w.resolve(f.0, within, t).0)
            .collect();
        self.params.insert(f, p.clone());
        p
    }

    fn same_signature(&mut self, a: (usize, u32), b: (usize, u32)) -> bool {
        let (pa, pb) = (&self.w.function(a).params, &self.w.function(b).params);
        if pa.len() != pb.len() {
            return false;
        }
        let (ta, tb) = (self.params_of(a), self.params_of(b));
        ta.iter()
            .zip(&tb)
            .zip(pa.iter().zip(pb))
            .all(|((x, y), (a, b))| x == y || spelled_alike(&a.1, &b.1))
    }

    fn member(&mut self, on: Ty, name: &str, byte: u32) -> (Ty, bool) {
        let here = self.contract_at(byte);
        let known = |t: Ty| (t, false);
        match on {
            Ty::Contract(c) => {
                let (order, complete, guessed) = {
                    let c = &self.w.contracts[c];
                    (c.order.clone(), c.complete, c.doubt)
                };
                let own = match self.in_order(&order, name, here) {
                    Hit::Functions(own) => own,
                    Hit::Other(e @ Ent::Var(..)) => {
                        let (t, d) = self.entity(&[e], guessed);
                        return (Ty::Getter(Box::new(t)), d);
                    }
                    _ => Vec::new(),
                };
                let on = Ty::Contract(c);
                let a = self.attached(&on, name, byte);
                if own.is_empty() && a.functions.is_empty() {
                    let missing = match address_member(name) {
                        Some(t) => t,
                        None if !complete => Ty::Unknown,
                        None => return self.unattached(a),
                    };
                    return known(missing);
                }
                let doubt = a.doubt
                    || guessed && own.iter().any(|f| self.w.owner_of(*f) != Some(c));
                (
                    Ty::Functions(Box::new(Set {
                        own,
                        attached: a.functions,
                        receiver: on,
                    })),
                    doubt,
                )
            }
            Ty::Super(c) => {
                let order: Vec<usize> =
                    self.w.contracts[c].order.iter().skip(1).copied().collect();
                match self.in_order(&order, name, here) {
                    Hit::Functions(mut own) => {
                        if own.iter().any(|f| !self.w.function(*f).is_abstract) {
                            own.retain(|f| !self.w.function(*f).is_abstract);
                        }
                        (set(own), self.w.contracts[c].doubt)
                    }
                    _ if self.w.contracts[c].complete => known(Ty::Absent),
                    _ => known(Ty::Unknown),
                }
            }
            Ty::Struct(f, i) => {
                let s = &self.w.files[f].sol.structs[i as usize];
                if let Some((_, t)) = s.fields.iter().find(|(n, _)| n == name) {
                    return self.w.resolve(f, self.w.owner(f, s.owner), t);
                }
                self.value_member(Ty::Struct(f, i), name, byte)
            }
            Ty::Elem(_) | Ty::Array(_) | Ty::Map(_) | Ty::Named(..) => {
                self.value_member(on, name, byte)
            }
            Ty::Outside(ref path, _) => {
                let path = path.clone();
                let a = self.attached(&on, name, byte);
                if a.functions.is_empty() {
                    return known(Ty::OutsideFunction(path));
                }
                // The outside type may declare the name itself.
                (attached_set(a.functions, on), a.doubt)
            }
            Ty::Meta(t) => self.static_member(*t, name, here),
            Ty::Module(m) => {
                let found = self.w.global(m, name);
                if let Some(m) = found.module {
                    return (Ty::Module(m), found.doubt);
                }
                if let Some(p) = found.outside {
                    let t = Ty::Outside(p.to_string(), name.to_string());
                    return known(Ty::Meta(Box::new(t)));
                }
                self.entity(&found.ents, found.doubt)
            }
            Ty::OutsideModule(p) => {
                known(Ty::Meta(Box::new(Ty::Outside(p, name.to_string()))))
            }
            Ty::TypeInfo(t) => known(match name {
                "max" | "min" => *t,
                "name" => elem("string"),
                "creationCode" | "runtimeCode" => elem("bytes"),
                "interfaceId" => elem("bytes4"),
                _ => Ty::Unknown,
            }),
            Ty::Functions(_) => known(match name {
                "selector" => elem("bytes4"),
                "address" => elem("address"),
                _ => Ty::Unknown,
            }),
            Ty::Magic(on) => known(match (on, name) {
                ("msg", "sender") | ("tx", "origin") | ("block", "coinbase") => {
                    elem("address")
                }
                ("msg", "data") => elem("bytes"),
                ("msg", "sig") => elem("bytes4"),
                ("block", "blockhash") => Ty::Returns(vec![elem("bytes32")]),
                ("msg", "value" | "gas") | ("tx", "gasprice") | ("block", _) => {
                    elem("uint256")
                }
                ("abi", "decode") => Ty::AbiDecode,
                ("abi", _) => Ty::Returns(vec![elem("bytes")]),
                _ => Ty::Unknown,
            }),
            _ => known(Ty::Unknown),
        }
    }

    /// `x.name` for a value that is no contract: what `using` attaches,
    /// then what every such value has.
    fn value_member(&mut self, on: Ty, name: &str, byte: u32) -> (Ty, bool) {
        let a = self.attached(&on, name, byte);
        if !a.functions.is_empty() {
            return (attached_set(a.functions, on), a.doubt);
        }
        let native = match (&on, name) {
            (Ty::Array(_) | Ty::Elem(_), "length") => Some(elem("uint256")),
            (Ty::Array(t), "push" | "pop") => Some(Ty::Returns(vec![(**t).clone()])),
            (Ty::Elem(b), "push" | "pop") if b == "bytes" => {
                Some(Ty::Returns(vec![elem("bytes1")]))
            }
            (Ty::Elem(a), _) if a == "address" => address_member(name),
            _ => None,
        };
        match native {
            Some(t) => (t, false),
            None => self.unattached(a),
        }
    }

    /// A member no type and no `using` that was read has.
    fn unattached(&self, a: Attached) -> (Ty, bool) {
        let t = match a.outside {
            Some(p) => Ty::OutsideFunction(p),
            None if a.unsure => Ty::Unknown,
            None => Ty::Absent,
        };
        (t, false)
    }

    /// `T.name`, `T` a type.
    fn static_member(&mut self, t: Ty, name: &str, here: Option<usize>) -> (Ty, bool) {
        match t {
            Ty::Contract(c) => {
                let (order, complete, guessed) = {
                    let c = &self.w.contracts[c];
                    (c.order.clone(), c.complete, c.doubt)
                };
                match self.in_order(&order, name, here) {
                    Hit::Functions(own) => {
                        let doubt =
                            guessed && own.iter().any(|f| self.w.owner_of(*f) != Some(c));
                        (set(own), doubt)
                    }
                    Hit::Other(e) => self.entity(&[e], guessed),
                    Hit::None if complete => (Ty::Absent, false),
                    Hit::None => (Ty::Unknown, false),
                }
            }
            Ty::Named(f, i) => {
                let n = &self.w.files[f].sol.names[i as usize];
                let t = match (&n.wraps, name) {
                    (Some(_), "wrap") => Ty::Returns(vec![Ty::Named(f, i)]),
                    (Some(w), "unwrap") => {
                        Ty::Returns(vec![self.w.resolve(f, None, w).0])
                    }
                    (None, _) => Ty::Named(f, i),
                    _ => Ty::Unknown,
                };
                (t, false)
            }
            Ty::Outside(path, _) => (Ty::OutsideFunction(path), false),
            // `bytes.concat(…)`, `string.concat(…)`.
            Ty::Elem(e) if name == "concat" => (Ty::Returns(vec![Ty::Elem(e)]), false),
            _ => (Ty::Unknown, false),
        }
    }

    /// The functions named `name` that a `using` in force at `byte`
    /// attaches to `on`: those of the contract around it, those at the
    /// level of the file, those declared `global` beside the type. A
    /// contract inherits its bases' before Solidity 0.7.
    fn attached(&mut self, on: &Ty, name: &str, byte: u32) -> Attached {
        let mut out = Attached::default();
        let here = self.contract_at(byte);
        let mut scopes: Vec<(usize, Option<usize>, bool)> =
            vec![(self.file, None, false)];
        if let Some(c) = here {
            if self.sol.version.is_some_and(|v| v < 7) {
                for o in &self.w.contracts[c].order {
                    scopes.push((self.w.contracts[*o].file, Some(*o), false));
                }
            } else {
                scopes.push((self.file, here, false));
            }
        }
        let home = match on {
            Ty::Contract(c) => Some(self.w.contracts[*c].file),
            Ty::Struct(f, _) | Ty::Named(f, _) => Some(*f),
            _ => None,
        };
        if let Some(f) = home.filter(|f| *f != self.file) {
            scopes.push((f, None, true));
        }
        let w = self.w;
        for (file, owner, global) in scopes {
            for u in &w.files[file].sol.usings {
                if w.owner(file, u.owner) != owner || global && !u.global {
                    continue;
                }
                let mut doubt = false;
                if let Some(t) = &u.target {
                    let (t, d) = w.resolve(file, owner, t);
                    doubt = d;
                    if t != *on {
                        out.unsure |= has_unknown(&t) || has_unknown(on);
                        continue;
                    }
                }
                let mut paths: Vec<String> = u
                    .functions
                    .iter()
                    .filter(|f| last(f) == name)
                    .cloned()
                    .collect();
                if !u.library.is_empty() {
                    paths.push(format!("{}.{name}", u.library));
                }
                for p in paths {
                    let found = w.path(file, owner, &p);
                    if let Some(p) = found.outside {
                        out.outside = Some(p.to_string());
                        continue;
                    }
                    if found.ents.is_empty() && !u.library.is_empty() {
                        out.unsure |= w.path(file, owner, &u.library).is_empty();
                    }
                    for e in found.ents {
                        let Ent::Function(f, i) = e else { continue };
                        let one = w.function((f, i));
                        if one.kind != SolFunctionKind::Function
                            || one.private && w.owner_of((f, i)) != here
                            || out.functions.contains(&(f, i))
                        {
                            continue;
                        }
                        out.functions.push((f, i));
                        out.doubt |= doubt || found.doubt;
                    }
                }
            }
        }
        out
    }

    fn call_of(
        &mut self,
        i: u32,
        callee: u32,
        args: &[u32],
        names: &[String],
        byte: u32,
    ) -> (Ty, bool) {
        if let SolExpr::New(t) = &self.sol.exprs[callee as usize].1 {
            let (t, doubt) = self.here(t, byte);
            match &t {
                Ty::Contract(c) => {
                    self.calls.insert(i, self.constructs(*c, doubt));
                }
                Ty::Outside(p, _) => {
                    self.calls.insert(i, Called::Outside(p.clone()));
                }
                _ => {}
            }
            return (t, doubt);
        }
        let (on, doubt) = self.eval(callee);
        let written_name = match &self.sol.exprs[callee as usize].1 {
            SolExpr::Name(n) => Some(n.as_str()),
            _ => None,
        };
        match on {
            Ty::Functions(set) => {
                let given: Vec<(Ty, bool)> = args.iter().map(|a| self.eval(*a)).collect();
                let given: Vec<Ty> = given
                    .into_iter()
                    // A guessed type rules nothing out.
                    .map(|(t, d)| if d { Ty::Unknown } else { t })
                    .collect();
                let (picked, unsure) = self.pick(&set, &given, names);
                let mut result: Option<(Ty, bool)> = None;
                for f in &picked {
                    let within = self.w.owner_of(*f);
                    let mut ts: Vec<(Ty, bool)> = self
                        .w
                        .function(*f)
                        .returns
                        .iter()
                        .map(|t| self.w.resolve(f.0, within, t))
                        .collect();
                    let one = if ts.len() == 1 {
                        ts.remove(0)
                    } else {
                        let d = ts.iter().any(|t| t.1);
                        (Ty::Tuple(ts.into_iter().map(|t| t.0).collect()), d)
                    };
                    result = match result {
                        Some(r) if r.0 != one.0 => Some((Ty::Unknown, false)),
                        _ => Some(one),
                    };
                }
                let doubt = doubt || unsure;
                self.calls.insert(i, Called::To(picked, doubt));
                let (t, d) = result.unwrap_or((Ty::Unknown, false));
                (t, d || doubt)
            }
            Ty::Returns(mut r) => {
                // A local that holds a function is recorded as such.
                let local = written_name.is_some_and(|n| self.locals.contains_key(n));
                if !local {
                    self.calls.insert(i, Called::Nothing);
                }
                let t = if r.len() == 1 {
                    r.remove(0)
                } else {
                    Ty::Tuple(r)
                };
                (t, doubt)
            }
            Ty::Getter(t) => {
                self.calls.insert(i, Called::Nothing);
                let mut t = *t;
                for _ in args {
                    t = match t {
                        Ty::Map(v) | Ty::Array(v) => *v,
                        _ => Ty::Unknown,
                    };
                }
                // A struct's getter returns its fields.
                if matches!(t, Ty::Struct(..)) {
                    t = Ty::Unknown;
                }
                (t, doubt)
            }
            Ty::Meta(t) => (*t, doubt),
            Ty::AbiDecode => {
                self.calls.insert(i, Called::Nothing);
                let t = match args.get(1).map(|a| self.eval(*a)) {
                    Some((Ty::Meta(t), d)) => (*t, d),
                    Some((Ty::Tuple(ts), d)) => (
                        Ty::Tuple(
                            ts.into_iter()
                                .map(|t| match t {
                                    Ty::Meta(t) => *t,
                                    _ => Ty::Unknown,
                                })
                                .collect(),
                        ),
                        d,
                    ),
                    _ => (Ty::Unknown, false),
                };
                (t.0, t.1 || doubt)
            }
            Ty::OutsideFunction(p) => {
                self.calls.insert(i, Called::Outside(p));
                (Ty::Unknown, false)
            }
            Ty::Absent => {
                self.calls.insert(i, Called::Nothing);
                (Ty::Unknown, false)
            }
            _ => (Ty::Unknown, false),
        }
    }

    /// The functions of `set` that take the arguments, and whether that is
    /// in doubt.
    fn pick(
        &mut self,
        set: &Set,
        args: &[Ty],
        names: &[String],
    ) -> (Vec<(usize, u32)>, bool) {
        let mut by_count: Vec<((usize, u32), bool)> = Vec::new();
        let all = set
            .own
            .iter()
            .map(|f| (*f, false))
            .chain(set.attached.iter().map(|f| (*f, true)));
        for (f, attached) in all.clone() {
            let params = &self.w.function(f).params;
            let skip = usize::from(attached);
            let fits = params.len() == args.len() + skip
                && names
                    .iter()
                    .all(|n| params[skip..].iter().any(|(p, _)| p == n));
            if fits {
                by_count.push((f, attached));
            }
        }
        if by_count.is_empty() {
            // What was read of the call or of the function is not all.
            return (all.map(|(f, _)| f).collect(), true);
        }
        if by_count.len() == 1 {
            return (vec![by_count[0].0], false);
        }
        let mut by_type: Vec<(usize, u32)> = Vec::new();
        for (f, attached) in &by_count {
            let params = self.params_of(*f);
            let skip = usize::from(*attached);
            let written = &self.w.function(*f).params;
            let fits = (!attached || self.converts(&set.receiver, &params[0]))
                && args.iter().enumerate().all(|(i, a)| {
                    let at = match names.get(i) {
                        Some(n) => written.iter().position(|(p, _)| p == n),
                        None => Some(i + skip),
                    };
                    at.and_then(|at| params.get(at))
                        .is_none_or(|p| self.converts(a, p))
                });
            if fits {
                by_type.push(*f);
            }
        }
        match by_type.len() {
            0 => (by_count.into_iter().map(|(f, _)| f).collect(), true),
            1 => (by_type, false),
            _ => (by_type, true),
        }
    }

    /// Whether a value of type `from` can be passed as `to`: `false` only
    /// when both are known and Solidity converts neither way unasked.
    fn converts(&self, from: &Ty, to: &Ty) -> bool {
        if from == to {
            return true;
        }
        let old = self.sol.version.is_some_and(|v| v < 5);
        match (from, to) {
            (Ty::Elem(a), Ty::Elem(b)) => widens(a, b),
            (Ty::Number, Ty::Elem(b)) => b.starts_with("uint") || b.starts_with("int"),
            (Ty::HexNumber, Ty::Elem(b)) => {
                b.starts_with("uint")
                    || b.starts_with("int")
                    || b == "address"
                    || b.starts_with("bytes") && b != "bytes"
            }
            (Ty::Text, Ty::Elem(b)) => b == "string" || b.starts_with("bytes"),
            (Ty::HexText, Ty::Elem(b)) => b.starts_with("bytes"),
            (Ty::Contract(a), Ty::Contract(b)) => {
                let a = &self.w.contracts[*a];
                !a.complete || a.order.contains(b)
            }
            (Ty::Contract(_) | Ty::Outside(..), Ty::Elem(b)) => old && b == "address",
            (Ty::Array(a), Ty::Array(b)) | (Ty::Map(a), Ty::Map(b)) => {
                a == b || has_unknown(a) || has_unknown(b)
            }
            (Ty::Returns(_) | Ty::Functions(_), Ty::Returns(_)) => true,
            (a, b) => !(is_plain(a) && is_plain(b)),
        }
    }
}

fn set(own: Vec<(usize, u32)>) -> Ty {
    Ty::Functions(Box::new(Set {
        own,
        attached: Vec::new(),
        receiver: Ty::Unknown,
    }))
}

fn attached_set(attached: Vec<(usize, u32)>, receiver: Ty) -> Ty {
    Ty::Functions(Box::new(Set {
        own: Vec::new(),
        attached,
        receiver,
    }))
}

/// The members every address has.
fn address_member(name: &str) -> Option<Ty> {
    Some(match name {
        "balance" => elem("uint256"),
        "code" => elem("bytes"),
        "codehash" => elem("bytes32"),
        "transfer" => Ty::Returns(Vec::new()),
        "send" => Ty::Returns(vec![elem("bool")]),
        "call" | "delegatecall" | "staticcall" | "callcode" => {
            Ty::Returns(vec![elem("bool"), elem("bytes")])
        }
        _ => return None,
    })
}

/// A type whose conversions are all known.
fn is_plain(t: &Ty) -> bool {
    match t {
        Ty::Elem(_)
        | Ty::Number
        | Ty::HexNumber
        | Ty::Text
        | Ty::HexText
        | Ty::Contract(_)
        | Ty::Struct(..)
        | Ty::Named(..)
        | Ty::Array(_)
        | Ty::Map(_)
        | Ty::Returns(_) => true,
        _ => false,
    }
}

fn has_unknown(t: &Ty) -> bool {
    match t {
        Ty::Unknown => true,
        Ty::Array(t) | Ty::Map(t) => has_unknown(t),
        _ => false,
    }
}

/// The bits of `uint8`, `int256`, `bytes4`; `None` for a type with none.
fn sized(t: &str) -> Option<(&str, u32)> {
    let at = t.find(|c: char| c.is_ascii_digit())?;
    Some((&t[..at], t[at..].parse().ok()?))
}

fn widens(a: &str, b: &str) -> bool {
    match (sized(a), sized(b)) {
        (Some(("uint", x)), Some(("int", y))) => x < y,
        (Some((ka, x)), Some((kb, y))) => ka == kb && x <= y,
        _ => a == b,
    }
}

/// The type of `c ? a : b` and of `a + b`.
fn either(a: Ty, b: Ty) -> Ty {
    match (a, b) {
        (a, b) if a == b => a,
        (Ty::Number | Ty::HexNumber, t @ (Ty::Elem(_) | Ty::Named(..)))
        | (t @ (Ty::Elem(_) | Ty::Named(..)), Ty::Number | Ty::HexNumber) => t,
        (Ty::Elem(a), Ty::Elem(b)) => {
            if widens(&a, &b) {
                Ty::Elem(b)
            } else if widens(&b, &a) {
                Ty::Elem(a)
            } else {
                Ty::Unknown
            }
        }
        _ => Ty::Unknown,
    }
}

/// Whether two types are written alike, a path by its last name.
fn spelled_alike(a: &SolType, b: &SolType) -> bool {
    match (a, b) {
        (SolType::Named(a), SolType::Named(b)) => last(a) == last(b),
        (SolType::Array(a), SolType::Array(b)) | (SolType::Map(a), SolType::Map(b)) => {
            spelled_alike(a, b)
        }
        _ => a == b,
    }
}
