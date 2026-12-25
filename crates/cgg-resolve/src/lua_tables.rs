//! Lua calls whose callee the source settles.
//!
//! A Lua module, class and object are all tables. The plugin records what
//! each local, global and table key is given ([`cgg_core::LuaFacts`]), with
//! every name looked up in its scope; [`settle`] follows a call's callee
//! through them: `local m = require("a.b")` is the table that file returns,
//! `self` in `function T:m()` is `T`, `setmetatable(o, { __index = T })` and
//! what a constructor returning it gives have `T`'s members, and
//! `local f = M.f` is the function `M.f` holds.
//!
//! The answer goes on the reference ([`FileFacts::ns_calls`]). It is given
//! only when every value on the way is known; any other call is left to the
//! resolvers that follow. A call of a table that provably lacks the name
//! names nothing, and one of a value a module outside the tree makes is that
//! module's ([`FileFacts::dep_receivers`]).

use std::collections::{HashMap, HashSet};

use cgg_core::{FileFacts, LuaExpr, LuaFacts, NsCall, classify_test_file};

/// How far a value is followed.
const MAX_DEPTH: usize = 64;
/// How many values one call may read.
const MAX_STEPS: usize = 2_000;
/// Members of one name in more places than this are read in the table's own
/// file and the caller's only.
const MAX_MEMBERS: usize = 256;
/// `setmetatable` calls of one file, past which none is read.
const MAX_METAS: usize = 256;

/// A table, by the expression making it: the file (by index) and its byte.
/// A call that gives an object is one: what the caller adds to the object is
/// not its constructor's.
type TableId = (usize, u32);
/// A function: the file (by index) and its start byte.
type Func = (usize, u32);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Unknown,
    /// Itself: `T.f = old` where `old` is `T.f`. Adds nothing to what else it
    /// is given.
    Itself,
    Nil,
    Table(TableId),
    /// One of these functions.
    Funcs(Vec<Func>),
    /// What a module outside the tree makes: the module, and the path from it
    /// (`tasty.assert`), empty when several.
    Outside(String, String),
}

/// A question whose answer is remembered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Ask<'a> {
    Var(usize, u32),
    /// A global, as a file sees it.
    Global(usize, &'a str),
    /// What a file returns.
    Module(usize),
    /// What a function returns.
    Results(Func),
    /// The table a member is written into ([`LuaFacts::fields`]).
    Holder(usize, usize),
    /// The table of a `setmetatable` ([`LuaFacts::metas`]).
    MetaOf(usize, usize),
    /// A table's member, as a file sees it. `None`: it has none.
    Member(usize, TableId, &'a str),
    /// What a member is given, when written onto a value from outside
    /// ([`LuaFacts::fields`]).
    Patch(usize, usize),
    /// Where a table's members are looked up after its own. `None`: nowhere.
    Base(TableId),
}

struct Tree<'a> {
    facts: &'a [FileFacts],
    /// Module name's last segment → each file's path as a module path.
    modules: HashMap<String, Vec<(Vec<String>, usize)>>,
    dirs: HashMap<usize, Vec<String>>,
    /// The directories modules are read from ([`Self::search_roots`]).
    roots: HashSet<Vec<String>>,
    /// The calls that may make a table, by identity.
    calls: HashMap<TableId, &'a LuaExpr>,
    /// Members by name: file, index in [`LuaFacts::fields`].
    members: HashMap<&'a str, Vec<(usize, usize)>>,
    globals: HashMap<&'a str, Vec<(usize, &'a LuaExpr)>>,
    test: Vec<bool>,
    /// The functions that are callables of the graph.
    defs: HashSet<Func>,
    /// The tables something unseen may add members to.
    open: HashSet<TableId>,

    known: HashMap<Ask<'a>, Option<Value>>,
    /// The questions being answered, by how many were open before each.
    busy: HashMap<Ask<'a>, usize>,
    /// The outermost open question an answer went round to: what rests on it
    /// is remembered only once that one is answered.
    round: usize,
    steps: usize,
}

fn lua(f: &FileFacts) -> Option<&LuaFacts> {
    f.lua.as_deref()
}

fn module_path(f: &FileFacts) -> Vec<String> {
    let path = match f.tree_path.is_empty() {
        true => f.path.to_string_lossy().into_owned(),
        false => f.tree_path.clone(),
    };
    path.strip_suffix(".lua")
        .unwrap_or(&path)
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
        .map(str::to_string)
        .collect()
}

fn segments(module: &str) -> Vec<&str> {
    module.split(['.', '/']).filter(|s| !s.is_empty()).collect()
}

/// Settles the Lua calls whose callee the source gives.
pub fn settle(facts: &mut [FileFacts]) {
    if !facts.iter().any(|f| f.lua.is_some()) {
        return;
    }
    let (calls, outside) = Tree::build(facts).answers();
    for (fi, ri, call) in calls {
        facts[fi].ns_calls.insert(ri, call);
    }
    for (fi, ri, module) in outside {
        facts[fi].dep_receivers.insert(ri, module);
    }
    for f in facts {
        f.lua = None;
    }
}

type Answers = (Vec<(usize, usize, NsCall)>, Vec<(usize, usize, String)>);

impl<'a> Tree<'a> {
    fn build(facts: &'a [FileFacts]) -> Self {
        let mut t = Tree {
            facts,
            modules: HashMap::new(),
            dirs: HashMap::new(),
            roots: HashSet::new(),
            calls: HashMap::new(),
            members: HashMap::new(),
            globals: HashMap::new(),
            test: vec![false; facts.len()],
            defs: HashSet::new(),
            open: HashSet::new(),
            known: HashMap::new(),
            busy: HashMap::new(),
            round: usize::MAX,
            steps: 0,
        };
        for (fi, f) in facts.iter().enumerate() {
            let Some(l) = lua(f) else {
                continue;
            };
            let mut path = module_path(f);
            t.dirs
                .insert(fi, path[..path.len().saturating_sub(1)].to_vec());
            if path.last().is_some_and(|s| s == "init") {
                path.pop();
            }
            if let Some(last) = path.last() {
                t.modules.entry(last.clone()).or_default().push((path, fi));
            }
            t.test[fi] =
                classify_test_file(std::path::Path::new(&*f.path_below_root()), "lua")
                    .is_some();
            for d in &f.definitions {
                if !d.attributes.iter().any(|a| a == "synthetic") {
                    t.defs.insert((fi, d.start_byte));
                }
            }
            for (i, field) in l.fields.iter().enumerate() {
                t.members
                    .entry(field.key.as_str())
                    .or_default()
                    .push((fi, i));
                t.index_calls(fi, &field.on);
                t.index_calls(fi, &field.value);
            }
            for (name, value) in &l.globals {
                t.globals
                    .entry(name.as_str())
                    .or_default()
                    .push((fi, value));
                t.index_calls(fi, value);
            }
            let values = l.vars.iter().flatten().chain(&l.returns).chain(&l.open);
            for e in values
                .chain(l.results.values().flatten())
                .chain(l.calls.iter().map(|c| &c.callee))
                .chain(l.metas.iter().flat_map(|(on, index)| [on, index]))
            {
                t.index_calls(fi, e);
            }
        }
        t.roots = t.search_roots();
        let mut open = HashSet::new();
        for (fi, f) in facts.iter().enumerate() {
            for e in lua(f).into_iter().flat_map(|l| &l.open) {
                if let Value::Table(id) = t.read(|t| t.eval(fi, e, 0)) {
                    open.insert(id);
                }
            }
        }
        t.open = open;
        // What was read of a table before all of these were known.
        t.known.clear();
        t
    }

    fn index_calls(&mut self, fi: usize, e: &'a LuaExpr) {
        match e {
            LuaExpr::Member(on, _) => self.index_calls(fi, on),
            LuaExpr::Call {
                callee, args, at, ..
            } => {
                self.calls.insert((fi, *at), e);
                self.index_calls(fi, callee);
                for a in args {
                    self.index_calls(fi, a);
                }
            }
            LuaExpr::Meta { target, index, .. } => {
                self.index_calls(fi, target);
                self.index_calls(fi, index);
            }
            _ => {}
        }
    }

    /// One reading, from a clean slate.
    fn read<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.steps = 0;
        self.round = usize::MAX;
        f(self)
    }

    /// The answer to `ask`, worked out by `f` once. A question that comes
    /// round to itself has no answer (`cut`) on the way round.
    fn ask(
        &mut self,
        ask: Ask<'a>,
        depth: usize,
        cut: Option<Value>,
        f: impl FnOnce(&mut Self) -> Option<Value>,
    ) -> Option<Value> {
        if let Some(known) = self.known.get(&ask) {
            return known.clone();
        }
        self.steps += 1;
        if depth > MAX_DEPTH || self.steps > MAX_STEPS {
            self.round = 0;
            return cut.map(|_| Value::Unknown);
        }
        if let Some(&at) = self.busy.get(&ask) {
            self.round = self.round.min(at);
            return cut;
        }
        // One place is kept for "gave up", which nothing answers.
        let at = self.busy.len() + 1;
        self.busy.insert(ask, at);
        let outer = std::mem::replace(&mut self.round, usize::MAX);
        let out = f(self);
        self.busy.remove(&ask);
        if self.round >= at {
            self.known.insert(ask, out.clone());
            self.round = outer;
        } else {
            self.round = self.round.min(outer);
        }
        out
    }

    /// The files a module name may mean, each with the directory it is read
    /// from.
    fn copies(&self, name: &str) -> Vec<(&[String], usize)> {
        let segs = segments(name);
        let named = segs.last().and_then(|l| self.modules.get(*l));
        named
            .into_iter()
            .flatten()
            .filter_map(|(path, f)| {
                let at = path.len().checked_sub(segs.len())?;
                let same = path[at..].iter().zip(&segs).all(|(a, b)| a == b);
                same.then_some((&path[..at], *f))
            })
            .collect()
    }

    /// The directories modules are read from: those of the `require("a.b")`s
    /// of the tree, and those whose files `require` one another by bare name.
    fn search_roots(&self) -> HashSet<Vec<String>> {
        let mut roots = HashSet::new();
        for (fi, dir) in &self.dirs {
            for import in &self.facts[*fi].imports {
                let name = import.path.trim();
                let path = segments(name).len() > 1;
                for (root, f) in self.copies(name) {
                    if (path || root == dir && f != *fi) && !roots.contains(root) {
                        roots.insert(root.to_vec());
                    }
                }
            }
        }
        roots
    }

    /// The file a `require` in file `from` loads: of several copies the one
    /// nearest it, when one is. `Err(true)` when the tree has none.
    ///
    /// The flag is whether the file is in its place: the caller is below the
    /// directory the name is read from, or other modules are read from there.
    /// `require("zip")` is more likely a library than `plugins/zip.lua`.
    fn module(&self, from: usize, name: &str) -> Result<(usize, bool), bool> {
        let mut copies = self.copies(name);
        if copies.is_empty() {
            return Err(true);
        }
        copies.retain(|(_, f)| *f != from);
        let placed = |root: &[String]| {
            self.dirs[&from].starts_with(root) || self.roots.contains(root)
        };
        let in_place: Vec<usize> = copies
            .iter()
            .filter(|(root, _)| placed(root))
            .map(|(_, f)| *f)
            .collect();
        if in_place.is_empty() {
            return match copies[..] {
                [(_, only)] => Ok((only, false)),
                _ => Err(false),
            };
        }
        let near = |f: &usize| {
            self.dirs[f]
                .iter()
                .zip(&self.dirs[&from])
                .take_while(|(a, b)| a == b)
                .count()
        };
        let best = in_place.iter().map(near).max();
        let mut nearest = in_place.iter().filter(|f| Some(near(f)) == best);
        match (nearest.next(), nearest.next()) {
            (Some(f), None) => Ok((*f, true)),
            _ => Err(false),
        }
    }

    /// The one value several are.
    fn agree(values: Vec<Value>) -> Value {
        let mut out = Value::Nil;
        for v in values {
            out = match (out, v) {
                (o, Value::Nil) => o,
                (Value::Nil, v) => v,
                (Value::Funcs(mut a), Value::Funcs(b)) => {
                    a.extend(b);
                    a.sort_unstable();
                    a.dedup();
                    Value::Funcs(a)
                }
                (o, v) if o == v => o,
                (Value::Outside(a, _), Value::Outside(b, _)) if a == b => {
                    Value::Outside(a, String::new())
                }
                _ => return Value::Unknown,
            };
        }
        out
    }

    fn eval_all(
        &mut self,
        given: &[(usize, &'a LuaExpr)],
        depth: usize,
    ) -> Option<Value> {
        let mut values: Vec<_> = given
            .iter()
            .map(|(f, e)| (*f, self.eval(*f, e, depth + 1)))
            .collect();
        // What a file puts back was there before: known when a file that
        // puts nothing back gives it.
        let back: HashSet<usize> = values
            .iter()
            .filter(|(_, v)| *v == Value::Itself)
            .map(|(f, _)| *f)
            .collect();
        if !back.is_empty() {
            if values.iter().all(|(f, _)| back.contains(f)) {
                return Some(Value::Unknown);
            }
            values.retain(|(_, v)| *v != Value::Itself);
        }
        Some(Self::agree(values.into_iter().map(|(_, v)| v).collect()))
    }

    fn eval(&mut self, fi: usize, e: &'a LuaExpr, depth: usize) -> Value {
        let facts = self.facts;
        let itself = Some(Value::Itself);
        match e {
            LuaExpr::Unknown => Value::Unknown,
            LuaExpr::Nil => Value::Nil,
            LuaExpr::Table(at) => Value::Table((fi, *at)),
            LuaExpr::Func(at) => Value::Funcs(vec![(fi, *at)]),
            LuaExpr::Var(v) => {
                let values = &lua(&facts[fi]).expect("a Lua file's local").vars;
                let given: Vec<_> = values[*v as usize].iter().map(|e| (fi, e)).collect();
                self.ask(Ask::Var(fi, *v), depth, itself, |t| {
                    t.eval_all(&given, depth)
                })
                .unwrap_or(Value::Unknown)
            }
            LuaExpr::Global(name) => self
                .ask(Ask::Global(fi, name), depth, itself, |t| {
                    t.global(fi, name, depth)
                })
                .unwrap_or(Value::Unknown),
            LuaExpr::Require(module) => match self.module(fi, module) {
                Ok((file, _)) => self.module_value(file, depth),
                Err(true) => Value::Outside(module.clone(), module.clone()),
                Err(false) => Value::Unknown,
            },
            LuaExpr::Member(on, key) => match self.eval(fi, on, depth + 1) {
                Value::Table(id) => self
                    .member(fi, id, key, depth + 1)
                    .unwrap_or(Value::Unknown),
                Value::Outside(m, path) => self.outside_member(fi, m, &path, key, depth),
                _ => Value::Unknown,
            },
            LuaExpr::Meta { target, at, .. } => match self.eval(fi, target, depth + 1) {
                v @ Value::Table(_) => v,
                _ => Value::Table((fi, *at)),
            },
            LuaExpr::Call { at, .. } => match self.result(fi, e, depth) {
                v @ (Value::Nil | Value::Funcs(_)) => v,
                _ => Value::Table((fi, *at)),
            },
        }
    }

    /// What a file returns.
    fn module_value(&mut self, file: usize, depth: usize) -> Value {
        let facts = self.facts;
        let returns = &lua(&facts[file]).expect("a Lua module").returns;
        if returns.is_empty() {
            return Value::Unknown;
        }
        let given: Vec<_> = returns.iter().map(|e| (file, e)).collect();
        self.ask(Ask::Module(file), depth, None, |t| {
            t.eval_all(&given, depth)
        })
        .unwrap_or(Value::Unknown)
    }

    /// A global: what the file itself gives it, else what the one other file
    /// that does gives it.
    fn global(&mut self, fi: usize, name: &str, depth: usize) -> Option<Value> {
        if cgg_core::stdlib::LUA_HOST_GLOBALS.contains(&name) {
            return None;
        }
        let all = self.globals.get(name)?;
        let mut given: Vec<_> = all.iter().filter(|(f, _)| *f == fi).copied().collect();
        if given.is_empty() {
            given = all
                .iter()
                .filter(|(f, _)| !self.test[*f] || self.test[fi])
                .copied()
                .collect();
            let first = given.first()?.0;
            if given.iter().any(|(f, _)| *f != first) {
                return None;
            }
        }
        self.eval_all(&given, depth)
    }

    /// What a call returns: what every `return` of the function gives.
    fn result(&mut self, fi: usize, call: &'a LuaExpr, depth: usize) -> Value {
        let LuaExpr::Call {
            callee,
            method,
            args,
            ..
        } = call
        else {
            return Value::Unknown;
        };
        let facts = self.facts;
        match self.eval(fi, callee, depth + 1) {
            Value::Funcs(funcs) => {
                let mut out = Vec::new();
                for (f, at) in funcs {
                    let results = lua(&facts[f]).and_then(|l| l.results.get(&at));
                    let given: Vec<_> =
                        results.into_iter().flatten().map(|e| (f, e)).collect();
                    out.push(
                        self.ask(Ask::Results((f, at)), depth, None, |t| {
                            t.eval_all(&given, depth)
                        })
                        .unwrap_or(Value::Unknown),
                    );
                }
                let v = Self::agree(out);
                // `function T:new() … setmetatable(o, self)`: an object of
                // the table it is called on, `T` or one derived from it.
                if let (Value::Table(made), LuaExpr::Member(on, _), true) =
                    (&v, &**callee, *method)
                    && self.made_of_self(*made, depth)
                    && let on @ Value::Table(_) = self.eval(fi, on, depth + 1)
                {
                    return on;
                }
                v
            }
            Value::Outside(m, path) => {
                let takes_ours = args.iter().any(|a| {
                    matches!(
                        self.eval(fi, a, depth + 1),
                        Value::Table(_) | Value::Funcs(_)
                    )
                });
                match takes_ours {
                    true => Value::Unknown,
                    false if path.is_empty() => Value::Outside(m, path),
                    false => Value::Outside(m, path + "()"),
                }
            }
            _ => Value::Unknown,
        }
    }

    /// What each `setmetatable` on the table makes its `__index`.
    fn metas(&mut self, id: TableId, depth: usize) -> Vec<&'a LuaExpr> {
        let facts = self.facts;
        let metas = lua(&facts[id.0]).map_or(&[][..], |l| &l.metas);
        if metas.len() > MAX_METAS {
            return vec![&LuaExpr::Unknown];
        }
        let mut out = Vec::new();
        for (i, (on, index)) in metas.iter().enumerate() {
            let on = self.ask(Ask::MetaOf(id.0, i), depth, None, |t| {
                Some(t.eval(id.0, on, depth + 1))
            });
            if on == Some(Value::Table(id)) {
                out.push(index);
            }
        }
        out
    }

    fn made_of_self(&mut self, made: TableId, depth: usize) -> bool {
        let selves = &lua(&self.facts[made.0]).expect("a Lua table").selves;
        self.metas(made, depth).iter().any(|index| {
            matches!(index, LuaExpr::Member(on, _)
                if matches!(**on, LuaExpr::Var(v) if selves.contains(&v)))
        })
    }

    fn base(&mut self, id: TableId, depth: usize) -> Option<Value> {
        let unknown = Some(Value::Unknown);
        self.ask(Ask::Base(id), depth, unknown, |t| {
            let metas = t.metas(id, depth);
            if metas.is_empty() {
                let call = t.calls.get(&id).copied()?;
                return Some(t.result(id.0, call, depth + 1));
            }
            let mut found = Vec::new();
            for index in metas {
                let LuaExpr::Member(on, key) = index else {
                    return Some(Value::Unknown);
                };
                match t.eval(id.0, on, depth + 1) {
                    // No `__index` at all.
                    Value::Table(mt) => {
                        found.extend(t.member(id.0, mt, key, depth + 1));
                    }
                    v @ Value::Outside(..) => found.push(v),
                    _ => return Some(Value::Unknown),
                }
            }
            match Self::agree(found) {
                Value::Nil => None,
                Value::Funcs(_) => Some(Value::Unknown),
                v => Some(v),
            }
        })
    }

    /// The members `key` written into table `id` itself: in its own file,
    /// where another file replaces it, and in the caller's. What a test puts
    /// in place is the test's.
    fn own(
        &mut self,
        from: usize,
        id: TableId,
        key: &str,
        depth: usize,
    ) -> Vec<(usize, &'a LuaExpr)> {
        let Some(all) = self.members.get(key).cloned() else {
            return Vec::new();
        };
        let facts = self.facts;
        let few = all.len() <= MAX_MEMBERS;
        let mut out: Vec<(usize, &LuaExpr)> = Vec::new();
        for (f, i) in all {
            let near = f == id.0 || f == from;
            if !near && (!few || self.test[f]) {
                continue;
            }
            let field = &lua(&facts[f]).expect("a Lua member").fields[i];
            let on = self.ask(Ask::Holder(f, i), depth, None, |t| {
                Some(t.eval(f, &field.on, depth + 1))
            });
            if on == Some(Value::Table(id)) {
                out.push((f, &field.value));
            }
        }
        out
    }

    /// What table `id` holds under `key`: a member of its own, one its
    /// constructor gives its objects, or its base's. `None` when it has none
    /// and nothing unseen may have added one.
    fn member(
        &mut self,
        from: usize,
        id: TableId,
        key: &'a str,
        depth: usize,
    ) -> Option<Value> {
        let itself = Some(Value::Itself);
        self.ask(Ask::Member(from, id, key), depth, itself, |t| {
            let mut given = t.own(from, id, key, depth);
            if given.is_empty() {
                given = t.of_objects(id, key, depth);
            }
            if !given.is_empty() {
                return t.eval_all(&given, depth);
            }
            let below = match t.base(id, depth + 1) {
                Some(Value::Table(b)) => t.member(from, b, key, depth + 1),
                Some(Value::Outside(m, path)) => {
                    Some(t.outside_member(from, m, &path, key, depth + 1))
                }
                other => other,
            };
            match below {
                None | Some(Value::Outside(..)) if t.open.contains(&id) => {
                    Some(Value::Unknown)
                }
                v => v,
            }
        })
    }

    /// What the files `of` accepts write as `key` onto the outside value at
    /// `path`: the functions, and whether anything else is given too.
    fn patches(
        &mut self,
        path: &str,
        key: &str,
        depth: usize,
        of: impl Fn(usize) -> bool,
    ) -> (Vec<Func>, Vec<Value>) {
        let (mut funcs, mut others) = (Vec::new(), Vec::new());
        let all = self.members.get(key).cloned().unwrap_or_default();
        if path.is_empty() || all.len() > MAX_MEMBERS {
            return (funcs, others);
        }
        let facts = self.facts;
        for (f, i) in all.into_iter().filter(|(f, _)| of(*f)) {
            let field = &lua(&facts[f]).expect("a Lua member").fields[i];
            let on = self.ask(Ask::Holder(f, i), depth, None, |t| {
                Some(t.eval(f, &field.on, depth + 1))
            });
            if !matches!(on, Some(Value::Outside(_, p)) if p == path) {
                continue;
            }
            let itself = Some(Value::Itself);
            match self.ask(Ask::Patch(f, i), depth, itself, |t| {
                Some(t.eval(f, &field.value, depth + 1))
            }) {
                Some(Value::Funcs(given)) => funcs.extend(given),
                other => others.push(other.unwrap_or(Value::Unknown)),
            }
        }
        funcs.sort_unstable();
        funcs.dedup();
        (funcs, others)
    }

    /// `key` read from the outside value at `path`: the module's own. A
    /// function the file itself writes there may come later (`local real =
    /// s.k; s.k = function() real() end`), so with one it is not known.
    fn outside_member(
        &mut self,
        from: usize,
        module: String,
        path: &str,
        key: &str,
        depth: usize,
    ) -> Value {
        let (funcs, others) = self.patches(path, key, depth, |f| f == from);
        if !funcs.is_empty() {
            return Value::Unknown;
        }
        if !others.is_empty() {
            return match others.contains(&Value::Itself) {
                true => Value::Unknown,
                false => Self::agree(others),
            };
        }
        let path = match path {
            "" => String::new(),
            path => format!("{path}.{key}"),
        };
        Value::Outside(module, path)
    }

    /// The functions a call of `key` on the outside value reaches: what the
    /// calling file writes there, else what another does, and whether that is
    /// doubtful: beside the module's own put back, or from a file other than
    /// one the caller `require`s for the value. A test's are its own.
    fn patched_call(
        &mut self,
        from: usize,
        on: &Value,
        key: &str,
    ) -> Option<(Vec<Func>, bool)> {
        let Value::Outside(_, path) = on else {
            return None;
        };
        self.members.get(key)?;
        let (own, others) = self.patches(path, key, 0, |f| f == from);
        if !own.is_empty() {
            return Some((own, !others.is_empty()));
        }
        let test = self.test.clone();
        let (funcs, others) = self.patches(path, key, 0, |f| !test[f]);
        if funcs.is_empty() {
            return None;
        }
        let known = funcs.len() == 1
            && others.is_empty()
            && self.loads(from, funcs[0].0) == Some(true)
            && self.module_value(funcs[0].0, 0) == *on;
        Some((funcs, !known))
    }

    /// `o.key = value` where the file makes `o` an object of table `id`.
    fn of_objects(
        &mut self,
        id: TableId,
        key: &str,
        depth: usize,
    ) -> Vec<(usize, &'a LuaExpr)> {
        let facts = self.facts;
        let all: Vec<usize> = self
            .members
            .get(key)
            .into_iter()
            .flatten()
            .filter(|(f, _)| *f == id.0)
            .map(|(_, i)| *i)
            .take(MAX_MEMBERS)
            .collect();
        let mut out = Vec::new();
        for i in all {
            let field = &lua(&facts[id.0]).expect("a Lua member").fields[i];
            let on = self.ask(Ask::Holder(id.0, i), depth, None, |t| {
                Some(t.eval(id.0, &field.on, depth + 1))
            });
            if let Some(Value::Table(o)) = on
                && o != id
                && o.0 == id.0
                && self.base(o, depth + 1) == Some(Value::Table(id))
            {
                out.push((id.0, &field.value));
            }
        }
        out
    }

    /// Whether file `fi` `require`s file `other`, and whether from its place
    /// ([`Self::module`]).
    fn loads(&self, fi: usize, other: usize) -> Option<bool> {
        let imports = self.facts[fi].imports.iter();
        imports
            .filter_map(|i| self.module(fi, i.path.trim()).ok())
            .filter(|(file, _)| *file == other)
            .map(|(_, placed)| placed)
            .max()
    }

    /// Whether the callee starts at a module that is not in its place.
    fn misplaced(&self, fi: usize, e: &LuaExpr) -> bool {
        let given = match root(e) {
            LuaExpr::Var(v) => {
                &lua(&self.facts[fi]).expect("a Lua file").vars[*v as usize]
            }
            e => std::slice::from_ref(e),
        };
        given.iter().any(|e| {
            matches!(root(e), LuaExpr::Require(m)
                if matches!(self.module(fi, m), Ok((_, false))))
        })
    }

    fn answers(&mut self) -> Answers {
        let (mut calls, mut outside) = (Vec::new(), Vec::new());
        let facts = self.facts;
        for (fi, f) in facts.iter().enumerate() {
            let Some(l) = lua(f) else {
                continue;
            };
            let at: HashMap<(u32, u32), &LuaExpr> = l
                .calls
                .iter()
                .map(|c| ((c.site_byte, c.receiver_len), &c.callee))
                .collect();
            for (ri, r) in f.references.iter().enumerate() {
                if r.value_ref || r.receiver_hint.starts_with('\u{1}') {
                    continue;
                }
                let Some(callee) = at.get(&(r.site_byte, r.receiver_hint.len() as u32))
                else {
                    continue;
                };
                let on_self = matches!(root(callee), LuaExpr::Var(v)
                    if l.selves.contains(v));
                let mut doubt = false;
                let found = self.read(|t| match callee {
                    LuaExpr::Member(on, key) => match t.eval(fi, on, 0) {
                        Value::Table(id) => t.member(fi, id, key, 0),
                        on @ Value::Outside(..) => match t.patched_call(fi, &on, key) {
                            Some((funcs, doubtful)) => {
                                doubt = doubtful;
                                Some(Value::Funcs(funcs))
                            }
                            None => Some(t.eval(fi, callee, 0)),
                        },
                        _ => Some(Value::Unknown),
                    },
                    e => Some(t.eval(fi, e, 0)),
                });
                let name = || match r.receiver_hint.as_str() {
                    "" => r.name.clone(),
                    on => format!("{on}.{}", r.name),
                };
                match found {
                    Some(Value::Funcs(mut funcs)) => {
                        // `local old = T.f; T.f = function() old() end`.
                        if funcs.len() > 1
                            && let LuaExpr::Var(v) = callee
                            && let Some(at) = enclosing_function(f, r.site_byte)
                            && !l.vars[*v as usize].contains(&LuaExpr::Func(at))
                        {
                            funcs.retain(|g| *g != (fi, at));
                        }
                        // One of them is no callable of the graph.
                        if !funcs.iter().all(|f| self.defs.contains(f)) {
                            continue;
                        }
                        let at = funcs
                            .iter()
                            .map(|(file, start)| (facts[*file].file, *start))
                            .collect();
                        // Another file's global may be another program's,
                        // unless this file loads that one.
                        let global = matches!(callee, LuaExpr::Global(_));
                        let doubtful = doubt
                            || funcs.iter().any(|(file, _)| {
                                *file != fi && !self.loads(fi, *file).unwrap_or(!global)
                            });
                        calls.push((
                            fi,
                            ri,
                            NsCall {
                                qn: name(),
                                defs: at,
                                doubtful,
                            },
                        ));
                    }
                    // No name in scope: a module's member or another
                    // block's local of the name is not what is called.
                    _ if r.receiver_hint.is_empty()
                        && matches!(callee, LuaExpr::Global(g)
                            if !self.globals.contains_key(g.as_str())) =>
                    {
                        calls.push((fi, ri, NsCall::new(name(), Vec::new())));
                    }
                    // An object of a table derived from it may have one.
                    _ if on_self || r.receiver_hint.is_empty() => {}
                    // The library of that name may have it.
                    None if self.misplaced(fi, callee) => {}
                    None => calls.push((fi, ri, NsCall::new(name(), Vec::new()))),
                    Some(Value::Outside(module, _)) => outside.push((fi, ri, module)),
                    _ => {}
                }
            }
        }
        (calls, outside)
    }
}

/// The start of the innermost function around `site`.
fn enclosing_function(f: &FileFacts, site: u32) -> Option<u32> {
    f.definitions
        .iter()
        .filter(|d| d.start_byte <= site && site < d.end_byte)
        .map(|d| d.start_byte)
        .max()
}

fn root(e: &LuaExpr) -> &LuaExpr {
    match e {
        LuaExpr::Member(on, _) => root(on),
        LuaExpr::Call { callee, .. } => root(callee),
        e => e,
    }
}
