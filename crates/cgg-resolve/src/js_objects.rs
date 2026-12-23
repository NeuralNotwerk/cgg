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
//! A key that something may replace is settled by neither: what the resolver
//! then finds by name is a guess ([`functions`]).

use std::collections::HashMap;

use cgg_core::{
    DefRecord, DefVariant, FileFacts, JsFunctionForm, JsMember, JsMemberValue, JsObject,
    NsCall,
};

use crate::ts_namespaces::{FileView, imports_name, plain_ident};

/// Names followed from key to key (`{ users }`, `{ list: users.all }`)
/// before giving up.
const MAX_HOPS: u8 = 8;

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
            .filter(|m| !m.doubtful)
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
            match &self.member(&path, key)?.value {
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
                JsMemberValue::Value => return None,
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
            JsMemberValue::Function { start, .. } => Some((start, m.doubtful)),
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
            JsMemberValue::Function { start, form } => Some((
                start,
                !matches!(form, JsFunctionForm::Method | JsFunctionForm::Named),
            )),
            _ => None,
        })
}

/// What a call is to become.
enum Settled {
    Call(NsCall),
    /// The same call, written as `receiver.name()`.
    Rewrite(String, String),
}

/// Settles the calls the file makes through its own objects.
pub fn settle(facts: &mut FileFacts) {
    if facts.js_objects.is_empty() {
        return;
    }
    let mut settled: Vec<(usize, Settled)> = Vec::new();
    {
        let f = &*facts;
        let objects = Objects::of(f);
        let view = FileView::of(std::slice::from_ref(f), 0);
        // Each function that is a key's, and the object `this` is in it.
        let mut this_of: HashMap<u32, &str> = HashMap::new();
        for o in &f.js_objects {
            for m in &o.members {
                if let JsMemberValue::Function { start, form } = m.value
                    && form != JsFunctionForm::Arrow
                {
                    this_of.insert(start, o.path.as_str());
                }
            }
        }
        let defs = Defs::of(f);
        for (ri, r) in f.references.iter().enumerate() {
            let recv = r.receiver_hint.as_str();
            if recv.is_empty()
                || r.value_ref
                || r.property_read
                || r.typed_receiver
                || f.ns_calls.contains_key(&ri)
            {
                continue;
            }
            let mut segs: Vec<&str> = recv
                .split('.')
                .map(|s| s.trim().trim_end_matches(['!', '?']))
                .collect();
            if !segs.iter().all(|s| plain_ident(s)) || !plain_ident(&r.name) {
                continue;
            }
            segs.push(r.name.as_str());
            let site = r.site_byte;
            let found = match segs.as_slice() {
                ["this", rest @ ..] => defs
                    .around(site)
                    .and_then(|start| this_of.get(&start))
                    .and_then(|path| objects.follow(path, rest)),
                [head, ..] if view.hidden(head, site, false) => None,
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
                [head, rest @ ..] => objects.follow(head, rest),
                [] => None,
            };
            let done = match found {
                None => continue,
                Some(Found::Function(start)) => defs.call(start),
                Some(Found::Path(path)) => named(f, &defs, &view, &path, site),
            };
            settled.extend(done.map(|s| (ri, s)));
        }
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
