//! Calls through a module-level JavaScript/TypeScript object literal:
//! `const api = { load() {…}, save: () => {…}, dep }`, `api.save()`.
//!
//! [`settle`] reads the calls in the file that writes the object, by scope:
//! the name must be the file's own there, no parameter or local. The
//! function goes on the reference ([`FileFacts::ns_calls`]), which the
//! intra-file linker binds as it stands; a key naming an import (`{ dep }`,
//! `dep` imported) makes the call the import's own. A call through an import
//! of the object is the module lookup's (`modules`), which reads the same
//! [`FileFacts::js_objects`].
//!
//! A name bound to a member (`const { list } = nest.users`, `const save =
//! api.save`; [`FileFacts::js_reads`]) stands for what it was read from.
//! Where that is another module's, or the call is written on a
//! `require('./m')`, the module lookup is asked with the path spelled out
//! ([`FileFacts::js_through`]). A key only a spread brings is looked up in
//! what is spread, last first.
//!
//! A key that something may replace is settled by neither: what the resolver
//! then finds by name is a guess ([`functions`]).

use std::collections::{HashMap, HashSet};

use cgg_core::graph::{CallEdge, Confidence, Graph, Uncertainty, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_core::{
    DefRecord, DefVariant, FileFacts, JsFunctionForm, JsMember, JsMemberValue, JsObject,
    JsRead, NsCall, RefRecord,
};

use crate::factories::TopLevelBinding;
use crate::modules::ModuleIndex;
use crate::ts_namespaces::{FileView, imports_name, plain_ident};

/// Names followed from key to key (`{ users }`, `{ list: users.all }`)
/// before giving up.
const MAX_HOPS: u8 = 8;

/// The most values of one name whose calls reach each of them.
const MAX_VALUES: usize = 8;

/// The objects of one file, by path.
#[derive(Debug, Default)]
pub(crate) struct Objects<'a> {
    by_path: HashMap<&'a str, &'a JsObject>,
}

/// Where a path of keys leads.
#[derive(Debug, PartialEq)]
pub(crate) enum Found<'a> {
    /// The function starting here.
    Function(u32),
    /// What the module calls by this path: the head a name the file
    /// declares or imports, not one of its objects.
    Path(Vec<&'a str>),
    /// The first of these paths to lead anywhere, those before it being
    /// known not to: what is spread into an object, last first.
    Spread(Vec<Vec<&'a str>>),
}

impl<'a> Objects<'a> {
    pub(crate) fn of(f: &'a FileFacts) -> Self {
        let mut by_path = HashMap::new();
        for o in &f.js_objects {
            by_path.entry(o.path.as_str()).or_insert(o);
        }
        Self { by_path }
    }

    pub(crate) fn has(&self, path: &str) -> bool {
        self.by_path.contains_key(path)
    }

    fn member(&self, path: &str, key: &str) -> Option<&'a JsMember> {
        self.by_path
            .get(path)?
            .members
            .iter()
            .find(|m| m.name == key)
    }

    pub(crate) fn get(&self, path: &str) -> Option<&'a JsObject> {
        self.by_path.get(path).copied()
    }

    /// Whether the object `path` is written whole and has no `key`.
    fn lacks(&self, path: &str, key: &str) -> bool {
        self.by_path.get(path).is_some_and(|o| {
            o.spreads.is_empty() && o.members.iter().all(|m| m.name != key)
        })
    }

    /// Where `rest` leads through what is spread into the object `path`,
    /// which has no key `rest[0]` of its own: the last spread to carry it.
    fn spread(&self, path: &str, rest: &[&'a str], hops: u8) -> Option<Found<'a>> {
        let o = self.by_path.get(path)?;
        let key = rest.first()?;
        if hops >= MAX_HOPS || o.written.iter().any(|w| w == key) {
            return None;
        }
        let mut found: Vec<Vec<&'a str>> = Vec::new();
        for base in o.spreads.iter().rev() {
            let Some(base) = base.as_deref() else { break };
            if self.lacks(base, key) {
                continue;
            }
            let mut segs: Vec<&'a str> = base.split('.').collect();
            let own = self.has(segs[0]);
            segs.extend(rest);
            if own && found.is_empty() {
                return self.follow_at(segs[0], &segs[1..], hops + 1);
            }
            found.push(segs);
            if own {
                break;
            }
        }
        (!found.is_empty()).then_some(Found::Spread(found))
    }

    /// Where the keys `rest` lead from the object `path`; `None` when a key
    /// is missing, may be replaced, or holds a value cgg cannot read.
    pub(crate) fn follow(&self, path: &str, rest: &[&'a str]) -> Option<Found<'a>> {
        self.follow_at(path, rest, 0)
    }

    fn follow_at(&self, path: &str, rest: &[&'a str], hops: u8) -> Option<Found<'a>> {
        let mut path = path.to_string();
        for (i, key) in rest.iter().enumerate() {
            let last = i + 1 == rest.len();
            let Some(member) = self.member(&path, key) else {
                return self.spread(&path, &rest[i..], hops);
            };
            if member.doubtful {
                return None;
            }
            match &member.value {
                JsMemberValue::Function { start, .. } => {
                    return last.then_some(Found::Function(*start));
                }
                JsMemberValue::Object => {
                    path.push('.');
                    path.push_str(key);
                }
                JsMemberValue::Name(n) => {
                    let mut segs: Vec<&'a str> = n.split('.').collect();
                    segs.extend(&rest[i + 1..]);
                    if segs.len() > 1 && self.has(segs[0]) {
                        return (hops < MAX_HOPS)
                            .then(|| self.follow_at(segs[0], &segs[1..], hops + 1))
                            .flatten();
                    }
                    return Some(Found::Path(segs));
                }
                JsMemberValue::True | JsMemberValue::Value => return None,
            }
        }
        None
    }
}

/// The start of each function the file's objects hold, and whether
/// something may replace it.
pub(crate) fn functions(f: &FileFacts) -> impl Iterator<Item = (u32, bool)> + '_ {
    f.js_objects
        .iter()
        .flat_map(|o| &o.members)
        .filter_map(|m| match m.value {
            JsMemberValue::Function { start, form } if form != JsFunctionForm::Option => {
                Some((start, m.doubtful))
            }
            _ => None,
        })
}

/// The start of each shorthand method in an object nested in the module's
/// own export ([`JsFunctionForm::Option`]).
pub(crate) fn option_methods(f: &FileFacts) -> impl Iterator<Item = u32> + '_ {
    f.js_objects
        .iter()
        .flat_map(|o| &o.members)
        .filter_map(|m| match m.value {
            JsMemberValue::Function {
                start,
                form: JsFunctionForm::Option,
            } => Some(start),
            _ => None,
        })
}

/// The start of each function the file's objects hold, and whether it is one
/// only a call through the object reaches: `save: () => {…}`, where a
/// method (`save() {…}`) and a function with a name of its own are
/// candidates for a call by name too.
pub(crate) fn reached_by_path(f: &FileFacts) -> impl Iterator<Item = (u32, bool)> + '_ {
    f.js_objects
        .iter()
        .flat_map(|o| &o.members)
        .filter_map(|m| match m.value {
            JsMemberValue::Function { start, form } if form != JsFunctionForm::Option => {
                Some((
                    start,
                    !matches!(form, JsFunctionForm::Method | JsFunctionForm::Named),
                ))
            }
            _ => None,
        })
}

/// What a call is to become.
enum Settled {
    Call(NsCall),
    /// The same call, written as `receiver.name()`.
    Rewrite(String, String),
    /// The call the module lookup is to try as `receiver.name()`.
    Through(String, String),
}

/// The names a file binds to members ([`FileFacts::js_reads`]), by name.
struct Reads<'a>(HashMap<&'a str, Vec<&'a JsRead>>);

impl<'a> Reads<'a> {
    fn of(f: &'a FileFacts) -> Self {
        let mut by_name: HashMap<&str, Vec<&JsRead>> = HashMap::new();
        for r in &f.js_reads {
            by_name.entry(r.name.as_str()).or_default().push(r);
        }
        Self(by_name)
    }

    /// The path `segs`, written at `site`, with its head read through the
    /// names bound to members, and where that path is written. `None` when
    /// the head is a value of its own there.
    fn expand(
        &self,
        view: &FileView<'_>,
        mut segs: Vec<&'a str>,
        mut site: u32,
    ) -> Option<(Vec<&'a str>, u32)> {
        for _ in 0..MAX_HOPS {
            let scope = view.binding(segs[0], site).ok()?;
            let mut reads = self
                .0
                .get(segs[0])
                .into_iter()
                .flatten()
                .filter(|r| r.scope == scope);
            let read = match (reads.next(), reads.next()) {
                (Some(read), None) => read,
                (None, _) if scope.is_none() => return Some((segs, site)),
                _ => return None,
            };
            let mut path: Vec<&str> = read.path.iter().map(String::as_str).collect();
            path.extend(&segs[1..]);
            (segs, site) = (path, read.site_byte);
        }
        None
    }
}

/// Marks the calls of a name the file gives more than one value, and those of
/// a member of an import that it writes ([`FileFacts::js_rewritten`]). Reads
/// the calls as written, so it goes before anything rewrites them.
pub fn mark_rewritten(facts: &mut FileFacts) {
    if facts.js_writes.is_empty() {
        return;
    }
    let f = &*facts;
    let view = FileView::of(std::slice::from_ref(f), 0);
    // What each name holds, by its scope, and each member of an import.
    type Scope = Option<(u32, u32)>;
    let mut names: HashMap<(&str, Scope), Vec<&str>> = HashMap::new();
    let mut members: HashMap<&str, usize> = HashMap::new();
    for w in &f.js_writes {
        let head = w.path.split('.').next().unwrap_or("");
        let Ok(scope) = view.binding(head, w.site_byte) else {
            continue;
        };
        if head.len() == w.path.len() {
            let values = names.entry((head, scope)).or_default();
            if w.value.is_empty() || !values.contains(&w.value.as_str()) {
                values.push(&w.value);
            }
        } else if scope.is_none() {
            *members.entry(&w.path).or_default() += 1;
        }
    }
    names.retain(|_, values| values.len() > 1);
    let reads = Reads::of(f);
    let rewritten = |r: &RefRecord| -> Option<bool> {
        if r.value_ref || r.property_read {
            return None;
        }
        let recv = r.receiver_hint.as_str();
        if recv.is_empty() {
            if r.dot_call {
                return None;
            }
            let scope = view.binding(&r.name, r.site_byte).ok()?;
            if names.contains_key(&(r.name.as_str(), scope)) {
                return Some(false);
            }
        }
        if members.is_empty() {
            return None;
        }
        let mut segs: Vec<&str> = match recv {
            "" => Vec::new(),
            _ => recv
                .split('.')
                .map(|s| s.trim().trim_end_matches(['!', '?']))
                .collect(),
        };
        segs.push(&r.name);
        let (segs, _) = reads.expand(&view, segs, r.site_byte)?;
        (2..=segs.len())
            .find_map(|n| members.get(segs[..n].join(".").as_str()))
            .map(|writes| *writes == 1)
    };
    let mut values: Vec<(u32, u32, Vec<String>)> = Vec::new();
    if !names.is_empty() {
        let mut written: HashMap<(&str, Scope), Vec<String>> = HashMap::new();
        for w in f.js_writes.iter().filter(|w| plain_ident(&w.value)) {
            if let Ok(scope) = view.binding(&w.path, w.site_byte)
                && names.contains_key(&(w.path.as_str(), scope))
                && view.binding(&w.value, w.site_byte) == Ok(None)
            {
                let of = written.entry((&w.path, scope)).or_default();
                if of.len() <= MAX_VALUES && !of.contains(&w.value) {
                    of.push(w.value.clone());
                }
            }
        }
        written.retain(|_, of| of.len() <= MAX_VALUES);
        for r in f.references.iter().filter(|r| {
            r.receiver_hint.is_empty() && !r.dot_call && !r.value_ref && !r.property_read
        }) {
            if let Ok(scope) = view.binding(&r.name, r.site_byte)
                && let Some(of) = written.get(&(r.name.as_str(), scope))
            {
                values.push((r.site_byte, r.site_line, of.clone()));
            }
        }
    }
    let marked: HashMap<u32, bool> = f
        .references
        .iter()
        .filter_map(|r| Some((r.site_byte, rewritten(r)?)))
        .collect();
    facts.js_rewritten = marked;
    if !values.is_empty() {
        facts.js.get_or_insert_default().values = values;
    }
}

/// The functions a call of a name with several values may run
/// ([`cgg_core::JsFacts::values`]), besides the one it was bound to.
pub(crate) fn other_values(
    graph: &Graph,
    facts: &[FileFacts],
    modix: &ModuleIndex<'_>,
    enclosing: &dyn Fn(&FileFacts, &crate::spans::SpanIndex, u32) -> Option<CallableId>,
    edges: &mut Vec<CallEdge>,
) {
    let mut found: Vec<CallEdge> = Vec::new();
    for f in facts {
        let Some(js) = f.js.as_deref().filter(|js| !js.values.is_empty()) else {
            continue;
        };
        let spans = crate::spans::SpanIndex::build(&f.definitions);
        for (site, site_line, values) in &js.values {
            let Some(src) = enclosing(f, &spans, *site) else {
                continue;
            };
            for value in values {
                let [dst] = modix.js_function_named(f.file, value)[..] else {
                    continue;
                };
                if dst != src {
                    found.push(CallEdge {
                        src,
                        dst,
                        site_line: *site_line,
                        site_byte: *site,
                        confidence: Confidence::Medium,
                        via: Via::Direct,
                        resolver: ResolverId::new("cross-file:imports"),
                        weight: 1,
                        uncertain: Some(Uncertainty::Candidates),
                        removed: false,
                    });
                }
            }
        }
    }
    if found.is_empty() {
        return;
    }
    let sites: HashSet<(CallableId, u32)> =
        found.iter().map(|e| (e.src, e.site_byte)).collect();
    let bound: HashSet<(CallableId, u32, CallableId)> = graph
        .edges
        .iter()
        .chain(edges.iter())
        .filter(|e| sites.contains(&(e.src, e.site_byte)))
        .map(|e| (e.src, e.site_byte, e.dst))
        .collect();
    found.retain(|e| !bound.contains(&(e.src, e.site_byte, e.dst)));
    edges.append(&mut found);
}

/// The functions held by a member that a file importing it writes
/// (`api.load = stub`), whoever calls the member. A test's stub is gone when
/// the test is, so tests' writes do not count.
pub(crate) fn overwritten(
    graph: &Graph,
    facts: &[FileFacts],
    modix: &ModuleIndex<'_>,
) -> Vec<CallableId> {
    let mut out = Vec::new();
    for f in facts {
        let mut writes = f
            .js_writes
            .iter()
            .filter(|w| w.path.contains('.'))
            .peekable();
        if writes.peek().is_none()
            || cgg_core::classify_test_file(&f.path, &f.language).is_some()
        {
            continue;
        }
        let view = FileView::of(std::slice::from_ref(f), 0);
        for w in writes {
            let (head, _) = w.path.split_once('.').unwrap_or_default();
            if view.binding(head, w.site_byte) != Ok(None) {
                continue;
            }
            let held = modix.js_import_member(f.file, &w.path);
            out.extend(held.into_iter().filter(|id| {
                let node = graph.callables.get(id);
                // The writer's own function is the definition.
                node.is_some_and(|c| c.file != f.file)
            }));
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Marks every call of a member that may be one of `written`, functions
/// another file overwrites: the calls through a receiver.
fn mark_overwritten(graph: &Graph, facts: &mut [FileFacts], written: &[CallableId]) {
    let written: HashSet<&CallableId> = written.iter().collect();
    let mut sites: HashMap<FileId, HashSet<u32>> = HashMap::new();
    for e in &graph.edges {
        if e.confidence == Confidence::High
            && written.contains(&e.dst)
            && let Some(src) = graph.callables.get(&e.src)
        {
            sites.entry(src.file).or_default().insert(e.site_byte);
        }
    }
    for f in facts {
        let Some(sites) = sites.get(&f.file) else {
            continue;
        };
        let through = f.references.iter().enumerate().filter(|(i, r)| {
            sites.contains(&r.site_byte)
                && !r.value_ref
                && (!r.receiver_hint.is_empty() || f.js_through.contains_key(i))
        });
        let calls: Vec<u32> = through.map(|(_, r)| r.site_byte).collect();
        f.js_rewritten.extend(calls.into_iter().map(|s| (s, false)));
    }
}

/// Takes the certainty off what [`mark_rewritten`] marked, and off the calls
/// of a member another file overwrites (`written`): a call of a name or
/// member that holds more than one value may reach any of them.
pub fn demote_rewritten(
    graph: &mut Graph,
    facts: &mut [FileFacts],
    written: &[CallableId],
    top_level: &mut [&mut Vec<TopLevelBinding>],
) {
    if !written.is_empty() {
        mark_overwritten(graph, facts, written);
    }
    let marked: HashMap<FileId, &HashMap<u32, bool>> = facts
        .iter()
        .filter(|f| !f.js_rewritten.is_empty())
        .map(|f| (f.file, &f.js_rewritten))
        .collect();
    if marked.is_empty() {
        return;
    }
    let sites: HashSet<u32> = marked.values().flat_map(|m| m.keys().copied()).collect();
    let callables = &graph.callables;
    let file_of = |id: &CallableId| callables.get(id).map(|c| c.file);
    let open = |file: FileId, site: u32, dst: &CallableId| {
        marked
            .get(&file)
            .and_then(|m| m.get(&site))
            .is_some_and(|defines| !defines || file_of(dst) != Some(file))
    };
    for e in &mut graph.edges {
        if e.confidence == Confidence::High
            && e.via == Via::Direct
            && sites.contains(&e.site_byte)
            && file_of(&e.src).is_some_and(|f| open(f, e.site_byte, &e.dst))
        {
            e.confidence = Confidence::Medium;
            e.uncertain = Some(Uncertainty::Candidates);
        }
    }
    for t in top_level.iter_mut().flat_map(|v| v.iter_mut()) {
        if t.confidence == Confidence::High
            && t.targets.iter().any(|dst| open(t.file, t.site_byte, dst))
        {
            t.confidence = Confidence::Medium;
        }
    }
}

/// `require('./m').api` at the start of a receiver.
fn on_require(receiver: &str) -> bool {
    crate::modules::loaded_module(receiver).is_some()
}

/// Settles the calls the file makes through its own objects.
pub fn settle(facts: &mut FileFacts) {
    let mut settled: Vec<(usize, Settled)> = Vec::new();
    let mut values: Vec<(RefRecord, NsCall)> = Vec::new();
    if !matches!(facts.language.as_str(), "javascript" | "typescript") {
        return;
    }
    if !facts.js_objects.is_empty() || !facts.js_reads.is_empty() {
        let f = &*facts;
        let file = Settler::of(f);
        for (ri, r) in f.references.iter().enumerate() {
            if r.value_ref
                || r.property_read
                || r.typed_receiver
                || f.ns_calls.contains_key(&ri)
            {
                continue;
            }
            settled.extend(file.settle(r).map(|s| (ri, s)));
        }
        for r in &f.js_value_reads {
            if let Some(Settled::Call(call)) = file.settle(r) {
                values.push((r.clone(), call));
            }
        }
    }
    for (ri, r) in facts.references.iter().enumerate() {
        if !r.typed_receiver && !r.value_ref && on_require(&r.receiver_hint) {
            let call = (r.receiver_hint.clone(), r.name.clone());
            facts.js_through.insert(ri, call);
        }
    }
    for (r, call) in values {
        facts.ns_calls.insert(facts.references.len(), call);
        facts.references.push(r);
    }
    for (ri, s) in settled {
        match s {
            Settled::Call(call) => {
                facts.ns_calls.insert(ri, call);
            }
            Settled::Rewrite(receiver, name) => {
                let r = &mut facts.references[ri];
                r.dot_call = false;
                (r.receiver_hint, r.name) = (receiver, name);
            }
            Settled::Through(receiver, name) => {
                facts.js_through.insert(ri, (receiver, name));
            }
        }
    }
}

/// What the calls of one file are settled against.
struct Settler<'a> {
    file: &'a FileFacts,
    objects: Objects<'a>,
    view: FileView<'a>,
    reads: Reads<'a>,
    defs: Defs<'a>,
    /// Each function that is a key's, and the object `this` is in it.
    this_of: HashMap<u32, &'a str>,
    /// The names some definition is a member of.
    owners: HashSet<&'a str>,
}

impl<'a> Settler<'a> {
    fn of(f: &'a FileFacts) -> Self {
        let mut this_of: HashMap<u32, &str> = HashMap::new();
        for o in &f.js_objects {
            for m in &o.members {
                if let JsMemberValue::Function { start, form } = m.value
                    && !matches!(form, JsFunctionForm::Arrow | JsFunctionForm::Option)
                {
                    this_of.insert(start, o.path.as_str());
                }
            }
        }
        Settler {
            file: f,
            objects: Objects::of(f),
            view: FileView::of(std::slice::from_ref(f), 0),
            reads: Reads::of(f),
            defs: Defs::of(f),
            this_of,
            owners: f
                .definitions
                .iter()
                .filter_map(|d| Some(d.qualified_name.split_once('.')?.0))
                .collect(),
        }
    }

    fn settle(&self, r: &'a RefRecord) -> Option<Settled> {
        let (f, objects, view) = (self.file, &self.objects, &self.view);
        let recv = r.receiver_hint.as_str();
        if recv.is_empty() && (r.dot_call || !self.reads.0.contains_key(r.name.as_str()))
        {
            return None;
        }
        let mut segs: Vec<&str> = match recv {
            "" => Vec::new(),
            _ => recv
                .split('.')
                .map(|s| s.trim().trim_end_matches(['!', '?']))
                .collect(),
        };
        if !segs.iter().all(|s| plain_ident(s)) || !plain_ident(&r.name) {
            return None;
        }
        segs.push(r.name.as_str());
        let written = r.site_byte;
        if segs[0] == "this" {
            let start = self.defs.around(written)?;
            let path = *self.this_of.get(&start)?;
            segs[0] = path;
            let found = objects.follow(path, &segs[1..])?;
            return self.found(found, &segs, written, false);
        }
        let count = segs.len();
        let (segs, site) = self.reads.expand(view, segs, written)?;
        let read = site != written || segs.len() != count;
        let found = match segs.as_slice() {
            ["module", "exports", rest @ ..] | ["exports", rest @ ..]
                if !objects.has(segs[0]) =>
            {
                match rest {
                    [head, more @ ..] if !more.is_empty() && objects.has(head) => {
                        objects.follow(head, more)
                    }
                    _ => objects.follow("", rest),
                }
            }
            [head, rest @ ..] if objects.has(head) => objects.follow(head, rest),
            // What another module holds, through the name it was read into.
            [head, ..] if read && (on_require(head) || imports_name(f, head)) => {
                let (name, receiver) = segs.split_last()?;
                return Some(Settled::Through(receiver.join("."), name.to_string()));
            }
            // `const make = Parser.make`, a class or a namespace of the file.
            [head, _, ..] if read && self.owners.contains(head) => {
                let (name, receiver) = segs.split_last()?;
                return Some(Settled::Rewrite(receiver.join("."), name.to_string()));
            }
            _ => None,
        };
        self.found(found?, &segs, site, read)
    }

    /// The call of what the path `segs`, written at `site`, was found to
    /// lead to.
    fn found(
        &self,
        found: Found<'_>,
        segs: &[&str],
        site: u32,
        read: bool,
    ) -> Option<Settled> {
        match found {
            // Which spread carries it is for the module lookup to say.
            Found::Spread(_) => {
                let (name, receiver) = segs.split_last()?;
                Some(Settled::Through(receiver.join("."), name.to_string()))
            }
            Found::Function(start) => self.defs.call(start),
            Found::Path(path) => {
                match named(self.file, &self.defs, &self.view, &path, site)? {
                    Settled::Rewrite(receiver, name) if read => {
                        Some(Settled::Through(receiver, name))
                    }
                    other => Some(other),
                }
            }
        }
    }
}

/// A file's definitions, by place and by name.
struct Defs<'a> {
    file: &'a FileFacts,
    /// `(start, end, index of the one around)`, outermost first.
    spans: Vec<(u32, u32, Option<usize>)>,
    qn: HashMap<u32, &'a str>,
    /// The functions of the top of the file, by name: `None` for a name
    /// more than one definition has.
    top: HashMap<&'a str, Option<u32>>,
}

impl<'a> Defs<'a> {
    fn of(file: &'a FileFacts) -> Self {
        let mut order: Vec<&DefRecord> = file.definitions.iter().collect();
        order.sort_by_key(|d| (d.start_byte, std::cmp::Reverse(d.end_byte)));
        let mut spans: Vec<(u32, u32, Option<usize>)> = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        let mut qn = HashMap::new();
        let mut top: HashMap<&str, Option<u32>> = HashMap::new();
        for (i, d) in order.into_iter().enumerate() {
            while open.last().is_some_and(|&o| spans[o].1 <= d.start_byte) {
                open.pop();
            }
            if open.is_empty()
                && matches!(
                    d.variant,
                    DefVariant::FreeFunction | DefVariant::AsyncFunction
                )
            {
                top.entry(&d.qualified_name)
                    .and_modify(|t| *t = None)
                    .or_insert(Some(d.start_byte));
            }
            spans.push((d.start_byte, d.end_byte, open.last().copied()));
            open.push(i);
            qn.entry(d.start_byte).or_insert(d.qualified_name.as_str());
        }
        Self {
            file,
            spans,
            qn,
            top,
        }
    }

    /// The start of the innermost definition around `site`.
    fn around(&self, site: u32) -> Option<u32> {
        let mut at = self
            .spans
            .partition_point(|&(s, _, _)| s <= site)
            .checked_sub(1);
        while let Some(i) = at {
            let (start, end, outer) = self.spans[i];
            if site < end {
                return Some(start);
            }
            at = outer;
        }
        None
    }

    fn call(&self, start: u32) -> Option<Settled> {
        let qn = self.qn.get(&start)?;
        let at = vec![(self.file.file, start)];
        Some(Settled::Call(NsCall::new(qn.to_string(), at)))
    }
}

/// The call of the module's `path` made at `site`: the file's own function,
/// or an import's.
fn named(
    f: &FileFacts,
    defs: &Defs<'_>,
    view: &FileView<'_>,
    path: &[&str],
    site: u32,
) -> Option<Settled> {
    let (name, receiver) = path.split_last()?;
    if receiver.is_empty()
        && let Some(own) = defs.top.get(name)
    {
        return defs.call((*own)?);
    }
    let head = path.first()?;
    // The import must mean the same where the call is.
    (imports_name(f, head) && !view.hidden(head, site, false))
        .then(|| Settled::Rewrite(receiver.join("."), name.to_string()))
}
