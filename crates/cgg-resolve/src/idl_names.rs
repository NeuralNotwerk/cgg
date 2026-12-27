//! What a reference in an interface file names.
//!
//! Protobuf, Smithy, GraphQL, OpenAPI and AsyncAPI name things exactly: by
//! package and the messages around a field, by namespace and `use`, by one
//! name for the whole schema, by a JSON pointer into a file. The plugins
//! record each definition's exact name and each reference as written
//! ([`cgg_core::idl::IdlFacts`]); [`settle`] looks every reference up by its
//! language's rules, so that of two packages' `Status` the one meant is the
//! one linked, and a name of a file outside the tree links to nothing.
//!
//! The answer goes on the reference ([`FileFacts::ns_calls`]). It is a guess
//! (never `high`) where the language's rule does not say which of several
//! copies is meant: the nearest one to the reference is taken.

use cgg_core::ids::FileId;
use cgg_core::{FileFacts, NsCall};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

/// A definition: the file (by index) and its start byte.
type Def = (usize, u32);

/// The scopes around a Protobuf name that are read, innermost first (the
/// outermost, no package at all, always is).
const MAX_SCOPES: usize = 64;

/// Settles the references of every interface file. A no-op without one.
pub fn settle(facts: &mut [FileFacts]) {
    if !facts.iter().any(|f| f.idl.is_some()) {
        return;
    }
    let ids: Vec<FileId> = facts.iter().map(|f| f.file).collect();
    let mut answers: Vec<(usize, usize, NsCall)> = Vec::new();
    for lang in ["proto", "smithy", "graphql"] {
        let tree = Names::build(facts, lang);
        for &fi in &tree.files {
            let Some(idl) = facts[fi].idl.as_deref() else {
                continue;
            };
            let sight = (lang == "proto").then(|| tree.proto_sight(fi));
            let uses: HashMap<&str, &str> = idl
                .imports
                .iter()
                .filter_map(|i| Some((i.path.rsplit_once('#')?.1, i.path.as_str())))
                .collect();
            // A name written many times in one message is one look-up.
            let mut known: HashMap<(u32, &str), (Vec<Def>, bool)> = HashMap::new();
            for r in &idl.refs {
                let (defs, guess) = match &sight {
                    Some(s) => known
                        .entry((r.scope, r.written.as_str()))
                        .or_insert_with(|| {
                            let scope = (r.scope as usize)
                                .checked_sub(1)
                                .and_then(|i| idl.scopes.get(i));
                            let scope = scope.map_or("", String::as_str);
                            tree.proto(fi, s, scope, &r.written)
                        })
                        .clone(),
                    None if lang == "smithy" => {
                        tree.smithy(fi, &uses, &idl.package, &r.written)
                    }
                    None => tree.graphql(fi, r.scope != 0, &r.written),
                };
                answers.push((fi, r.at, call(&ids, &r.written, defs, guess)));
            }
        }
    }
    pointers(facts, &ids, &mut answers);
    for (fi, at, call) in answers {
        facts[fi].ns_calls.insert(at, call);
    }
    for f in facts {
        f.idl = None;
    }
}

fn call(ids: &[FileId], written: &str, defs: Vec<Def>, doubtful: bool) -> NsCall {
    NsCall {
        qn: written.to_string(),
        defs: defs.into_iter().map(|(f, at)| (ids[f], at)).collect(),
        doubtful,
    }
}

/// How many leading components two paths share.
fn shared(a: &Path, b: &Path) -> usize {
    a.components()
        .zip(b.components())
        .take_while(|(x, y)| x == y)
        .count()
}

/// The definitions of one language's files.
struct Names<'a> {
    facts: &'a [FileFacts],
    files: Vec<usize>,
    /// By exact name, and whether each only extends the type.
    by_name: HashMap<&'a str, Vec<(Def, bool)>>,
    by_file_name: HashMap<&'a std::ffi::OsStr, Vec<usize>>,
    /// Protobuf: per package and each package around it (`a`, `a.b`), its
    /// files.
    packages: HashMap<&'a str, HashSet<usize>>,
}

impl<'a> Names<'a> {
    fn build(facts: &'a [FileFacts], lang: &str) -> Self {
        let mut t = Names {
            facts,
            files: Vec::new(),
            by_name: HashMap::new(),
            by_file_name: HashMap::new(),
            packages: HashMap::new(),
        };
        for (fi, f) in facts.iter().enumerate() {
            let Some(idl) = f.idl.as_deref().filter(|_| f.language == lang) else {
                continue;
            };
            t.files.push(fi);
            for n in &idl.names {
                t.by_name
                    .entry(n.name.as_str())
                    .or_default()
                    .push(((fi, n.start_byte), n.extends));
            }
            if let Some(name) = f.path.file_name() {
                t.by_file_name.entry(name).or_default().push(fi);
            }
            if lang == "proto" && !idl.package.is_empty() {
                let p = idl.package.as_str();
                for end in p.match_indices('.').map(|(i, _)| i).chain([p.len()]) {
                    t.packages.entry(&p[..end]).or_default().insert(fi);
                }
            }
        }
        t
    }

    fn idl(&self, fi: usize) -> &'a cgg_core::idl::IdlFacts {
        // Every file of `files` has one.
        self.facts[fi].idl.as_deref().expect("an interface file")
    }

    /// Of `of`, the files sharing the longest directory with `from`.
    fn nearest(&self, from: usize, of: impl Iterator<Item = usize>) -> Vec<usize> {
        let mut best = 0;
        let mut out = Vec::new();
        for fi in of {
            let near = shared(&self.facts[from].path, &self.facts[fi].path);
            if near > best {
                best = near;
                out.clear();
            }
            if near == best && !out.contains(&fi) {
                out.push(fi);
            }
        }
        out
    }

    /// The files a Protobuf file sees: itself, its imports, and what those
    /// import publicly.
    fn proto_sight(&self, fi: usize) -> HashSet<usize> {
        let mut seen = HashSet::from([fi]);
        let mut todo = vec![(fi, true)];
        while let Some((at, own)) = todo.pop() {
            for i in &self.idl(at).imports {
                if !own && !i.public {
                    continue;
                }
                let path = Path::new(&i.path);
                let named = path
                    .file_name()
                    .and_then(|n| self.by_file_name.get(n))
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|&t| t != at && self.facts[t].path.ends_with(path));
                for t in self.nearest(at, named) {
                    if seen.insert(t) {
                        todo.push((t, false));
                    }
                }
            }
        }
        seen
    }

    /// A Protobuf type name, looked up as protoc does: the innermost scope
    /// that has its first part must have all of it. A file whose imports the
    /// tree does not hold at the path written still reaches the one
    /// declaration of the full name, as a guess.
    fn proto(
        &self,
        fi: usize,
        sight: &HashSet<usize>,
        scope: &str,
        written: &str,
    ) -> (Vec<Def>, bool) {
        let at = |name: &str| -> Vec<Def> {
            self.by_name
                .get(name)
                .into_iter()
                .flatten()
                .map(|(d, _)| *d)
                .collect()
        };
        let seen = |name: &str| -> Vec<Def> {
            let mut v = at(name);
            v.retain(|(f, _)| sight.contains(f));
            v
        };
        let (absolute, name) = match written.strip_prefix('.') {
            Some(n) => (true, n),
            None => (false, written),
        };
        let first = name.split('.').next().unwrap_or(name);
        let whole = name.len() == first.len();
        let mut scopes = vec![if absolute { "" } else { scope }];
        while let Some(s) = scopes.last().filter(|s| !s.is_empty()) {
            // Each scope costs a look-up of a name as long as itself.
            let outer = s.rsplit_once('.').filter(|_| scopes.len() < MAX_SCOPES);
            scopes.push(outer.map_or("", |(outer, _)| outer));
        }
        let within = |scope: &str, name: &str| match scope {
            "" => name.to_string(),
            s => format!("{s}.{name}"),
        };
        for s in &scopes {
            let found = seen(&within(s, name));
            if !found.is_empty() {
                return (found, false);
            }
            // The first part is another thing here: protoc looks no further.
            let head = within(s, first);
            if !whole
                && (!seen(&head).is_empty()
                    || self
                        .packages
                        .get(head.as_str())
                        .is_some_and(|p| p.iter().any(|f| sight.contains(f))))
            {
                break;
            }
        }
        for s in &scopes {
            let found = at(&within(s, name));
            if !found.is_empty() {
                return (self.near_defs(fi, found), true);
            }
        }
        (Vec::new(), false)
    }

    /// Of `defs`, those in this file, else those in the nearest files.
    fn near_defs(&self, fi: usize, defs: Vec<Def>) -> Vec<Def> {
        let files = if defs.iter().any(|(f, _)| *f == fi) {
            vec![fi]
        } else {
            self.nearest(fi, defs.iter().map(|(f, _)| *f))
        };
        defs.into_iter()
            .filter(|(f, _)| files.contains(f))
            .collect()
    }

    /// A Smithy shape id: absolute, brought by a `use`, or of the file's own
    /// namespace. Two models of the tree may share a namespace.
    fn smithy(
        &self,
        fi: usize,
        uses: &HashMap<&str, &str>,
        namespace: &str,
        written: &str,
    ) -> (Vec<Def>, bool) {
        let id = match uses.get(written) {
            _ if written.contains('#') => written.to_string(),
            Some(used) => used.to_string(),
            None if namespace.is_empty() => written.to_string(),
            None => format!("{namespace}#{written}"),
        };
        let all: Vec<Def> = self
            .by_name
            .get(id.as_str())
            .into_iter()
            .flatten()
            .map(|(d, _)| *d)
            .collect();
        let total = all.len();
        let near = self.near_defs(fi, all);
        let own = near.iter().any(|(f, _)| *f == fi);
        (near, total > 1 && !own)
    }

    /// A GraphQL type: the schema has one of each name. The definition, or
    /// where the tree holds none the extensions of it; never an extension
    /// for the `head` of one (`extend type User` names what it extends).
    fn graphql(&self, fi: usize, head: bool, written: &str) -> (Vec<Def>, bool) {
        let named = self.by_name.get(written).map_or(&[][..], Vec::as_slice);
        let mut all: Vec<Def> = named
            .iter()
            .filter(|(_, extends)| !extends)
            .map(|(d, _)| *d)
            .collect();
        if all.is_empty() && !head {
            all = named.iter().map(|(d, _)| *d).collect();
        }
        let total = all.len();
        let near = self.near_defs(fi, all);
        let beside = near
            .iter()
            .all(|(f, _)| self.facts[*f].path.parent() == self.facts[fi].path.parent());
        let own = near.iter().any(|(f, _)| *f == fi);
        (near, !own && (total > 1 || !beside))
    }
}

/// `%7B` read back as `{`.
fn percent_decoded(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let mut out = Vec::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .filter(|_| bytes[i] == b'%')
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// `dir/../a.yaml` as `a.yaml`, without asking the file system.
fn normalized(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// How many `$ref`s in a row are followed.
const MAX_LINKS: usize = 8;

/// The OpenAPI and AsyncAPI documents of the tree.
struct Documents<'a> {
    facts: &'a [FileFacts],
    by_path: HashMap<PathBuf, usize>,
    by_file_name: HashMap<&'a std::ffi::OsStr, Vec<usize>>,
    /// The definition at a pointer.
    names: HashMap<(usize, &'a str), u32>,
    links: HashMap<(usize, &'a str), &'a str>,
}

impl<'a> Documents<'a> {
    /// The definition the pointer `written` in file `fi` names: a file,
    /// relative to that one, and a JSON pointer into it. A pointer to
    /// something inside a definition names that definition; `whole` is
    /// whether it names all of it. Where nothing is at the path written, the
    /// nearest document of that file name that has the pointer is a guess.
    fn follow(&self, fi: usize, written: &str) -> Option<Named> {
        let (mut fi, mut written) = (fi, written);
        let mut guess = false;
        for _ in 0..MAX_LINKS {
            let (file, pointer) = written.split_once('#').unwrap_or((written, ""));
            let pointer = percent_decoded(pointer);
            let mut target = fi;
            if !file.is_empty() {
                if file.contains("://") {
                    return None;
                }
                let file = percent_decoded(file);
                let from = &self.facts[fi].path;
                let path =
                    normalized(&from.parent().unwrap_or(Path::new("")).join(&file));
                target = match self.by_path.get(&path) {
                    Some(&t) => t,
                    None => {
                        guess = true;
                        let named = Path::new(&file)
                            .file_name()
                            .and_then(|n| self.by_file_name.get(n))?;
                        let has = |t: &&usize| self.at(**t, &pointer).is_some();
                        let near = |t: &&usize| shared(from, &self.facts[**t].path);
                        let best = named.iter().filter(has).map(|t| near(&t)).max()?;
                        let mut nearest =
                            named.iter().filter(has).filter(|t| near(t) == best);
                        match (nearest.next(), nearest.next()) {
                            (Some(t), None) => *t,
                            _ => return None,
                        }
                    }
                };
            }
            if let Some(next) = self.links.get(&(target, pointer.as_str())) {
                (fi, written) = (target, next);
                continue;
            }
            return self.at(target, &pointer).map(|(start, whole)| Named {
                def: (target, start),
                whole,
                guess,
            });
        }
        None
    }

    fn at(&self, fi: usize, pointer: &str) -> Option<(u32, bool)> {
        let mut at = pointer;
        while !at.is_empty() {
            if let Some(start) = self.names.get(&(fi, at)) {
                return Some((*start, at.len() == pointer.len()));
            }
            at = at.rsplit_once('/').map_or("", |(outer, _)| outer);
        }
        None
    }
}

/// What a `$ref` names.
struct Named {
    def: Def,
    whole: bool,
    guess: bool,
}

/// The `$ref`s of the OpenAPI and AsyncAPI documents.
fn pointers(
    facts: &[FileFacts],
    ids: &[FileId],
    answers: &mut Vec<(usize, usize, NsCall)>,
) {
    let documents: Vec<usize> = (0..facts.len())
        .filter(|&i| matches!(facts[i].language.as_str(), "openapi" | "asyncapi"))
        .collect();
    let mut docs = Documents {
        facts,
        by_path: HashMap::new(),
        by_file_name: HashMap::new(),
        names: HashMap::new(),
        links: HashMap::new(),
    };
    let mut ends: HashMap<Def, u32> = HashMap::new();
    for &fi in &documents {
        docs.by_path.insert(normalized(&facts[fi].path), fi);
        if let Some(n) = facts[fi].path.file_name() {
            docs.by_file_name.entry(n).or_default().push(fi);
        }
        if let Some(idl) = &facts[fi].idl {
            for n in &idl.names {
                docs.names.insert((fi, n.name.as_str()), n.start_byte);
            }
            for (at, to) in &idl.links {
                docs.links.insert((fi, at.as_str()), to.as_str());
            }
        }
        for d in &facts[fi].definitions {
            ends.insert((fi, d.start_byte), d.end_byte);
        }
    }
    for &fi in &documents {
        for r in facts[fi].idl.iter().flat_map(|i| &i.refs) {
            let site = facts[fi].references.get(r.at).map_or(0, |r| r.site_byte);
            // A pointer to a part of the definition it is written in is no
            // reference to that definition.
            let found = docs.follow(fi, &r.written).filter(|n| {
                n.whole
                    || n.def.0 != fi
                    || n.def.1 > site
                    || ends.get(&n.def).is_none_or(|e| *e <= site)
            });
            let guess = found.as_ref().is_some_and(|n| n.guess);
            let defs = found.into_iter().map(|n| n.def).collect();
            answers.push((fi, r.at, call(ids, &r.written, defs, guess)));
        }
    }
}
