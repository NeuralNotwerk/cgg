//! Python receivers whose class other declarations settle: an attribute
//! chain (`self.agents.writer.run`) and an entry of a dict the tree builds
//! (`AGENTS["writer"].run`, `AGENTS[name].run`).
//!
//! Runs after `type_hints::settle_python_member_refs`, on the calls and the
//! registrar arguments it left untyped. Nothing here is certain — a field
//! or an entry can be written elsewhere — so every type is marked
//! `weak_receiver_type`, which binds no better than `medium`. A plain
//! untyped parameter is never typed from its name.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Component, Path};

use cgg_core::{FileFacts, KeyedObject, RefRecord, VALUE_REF_HINT};

/// The run's module-level dicts of objects, by the last component of the
/// module holding them.
#[derive(Debug, Default)]
pub struct KeyedIndex {
    by_module: HashMap<String, Vec<KeyedModule>>,
    /// Fields two classes of one bare name give different types: which
    /// class a chain passes through is not known, so neither is the type.
    conflicting: HashSet<(String, String)>,
}

#[derive(Debug)]
struct KeyedModule {
    /// The module's path components (`pkg/reg.py`, `pkg/reg/__init__.py`
    /// → `…, pkg, reg`).
    path: Vec<String>,
    objects: Vec<KeyedObject>,
}

fn components(p: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => out.push(s.to_string_lossy().into_owned()),
            Component::ParentDir => {
                out.pop();
            }
            _ => {}
        }
    }
    out
}

fn module_path(p: &Path) -> Vec<String> {
    let mut path = components(p);
    if let Some(last) = path.pop() {
        let stem = last.rsplit_once('.').map_or(last.as_str(), |(s, _)| s);
        if stem != "__init__" {
            path.push(stem.to_string());
        }
    }
    path
}

impl KeyedIndex {
    pub fn build(all: &[FileFacts]) -> Self {
        let mut ix = KeyedIndex::default();
        let mut fields: HashMap<(&str, &str), &str> = HashMap::new();
        for f in all.iter().filter(|f| f.language == "python") {
            for ft in &f.field_types {
                let key = (ft.owner.as_str(), ft.field.as_str());
                if *fields.entry(key).or_insert(&ft.type_name) != ft.type_name {
                    ix.conflicting.insert((ft.owner.clone(), ft.field.clone()));
                }
            }
            let objects: Vec<KeyedObject> = f
                .keyed_objects
                .iter()
                .filter(|o| o.module_level)
                .cloned()
                .collect();
            let path = module_path(&f.path);
            if let Some(last) = path.last().filter(|_| !objects.is_empty()) {
                ix.by_module
                    .entry(last.clone())
                    .or_default()
                    .push(KeyedModule { path, objects });
            }
        }
        ix
    }

    /// The dict `name` of the module `spec` names from the file at
    /// `importer`, when exactly one file of the tree is that module and
    /// builds one.
    fn imported(&self, importer: &Path, spec: &str, name: &str) -> Vec<&KeyedObject> {
        let level = spec.chars().take_while(|c| *c == '.').count();
        let rest = spec[level..].split('.').filter(|s| !s.is_empty());
        let base = (level > 0).then(|| {
            let mut dir = components(importer);
            dir.truncate(dir.len().saturating_sub(level));
            dir
        });
        let mut path = base.clone().unwrap_or_default();
        path.extend(rest.map(str::to_string));
        let Some(modules) = path.last().and_then(|l| self.by_module.get(l)) else {
            return Vec::new();
        };
        let mut found = modules.iter().filter(|m| {
            if base.is_some() {
                m.path == path
            } else {
                m.path.ends_with(&path)
            }
        });
        match (found.next(), found.next()) {
            (Some(m), None) => m.objects.iter().filter(|o| o.container == name).collect(),
            _ => Vec::new(),
        }
    }
}

/// Splits `AGENTS["w"]` into the dict and what is between the brackets.
fn subscript(receiver: &str) -> Option<(&str, &str)> {
    let inner = receiver.strip_suffix(']')?;
    let open = inner.find('[')?;
    let key = inner[open + 1..].trim();
    // Not a slice, a nested subscript (`a[0]["k"]`) or a tuple.
    let plain = !key.is_empty() && !key.contains([':', ',', '[', ']']);
    (plain && dotted(&inner[..open])).then(|| (&inner[..open], key))
}

fn dotted(s: &str) -> bool {
    s.split('.').all(|p| {
        p.starts_with(|c: char| c.is_alphabetic() || c == '_')
            && p.chars().all(|c| c.is_alphanumeric() || c == '_')
    })
}

/// The string a key expression writes out, when it is a plain literal.
fn literal(key: &str) -> Option<&str> {
    let q = key.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let k = key.strip_prefix(q)?.strip_suffix(q)?;
    (!k.contains(['"', '\'', '\\'])).then_some(k)
}

struct Reader<'a> {
    path: &'a Path,
    facts: &'a FileFacts,
    locals: crate::scope::FileLocals,
    params: Vec<(u32, u32, String, String)>,
    fields: &'a HashMap<String, HashMap<String, String>>,
    keyed: &'a KeyedIndex,
    cap: usize,
}

impl Reader<'_> {
    /// The classes the receiver written `recv` at `site` may hold: one, or
    /// for a dict entry under a key cgg cannot read each of its values'.
    fn classes(&self, recv: &str, site: u32) -> Vec<String> {
        if let Some((dict, key)) = subscript(recv) {
            return self.entry(dict, key, site);
        }
        if recv.contains('.') && dotted(recv) {
            return self.chain(recv, site).into_iter().collect();
        }
        Vec::new()
    }

    fn entry(&self, dict: &str, key: &str, site: u32) -> Vec<String> {
        let objects = self.dict(dict, site);
        let wanted = literal(key);
        // A string prefix, a concatenation: a key cgg cannot read is any
        // key, but a number indexes a list.
        if wanted.is_none() && key.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
            return Vec::new();
        }
        let mut classes: BTreeSet<&str> = BTreeSet::new();
        for o in objects {
            if wanted.is_none() || o.key.is_none() || o.key.as_deref() == wanted {
                if o.class.is_empty() {
                    return Vec::new();
                }
                classes.insert(&o.class);
            }
        }
        let most = if wanted.is_some() { 1 } else { self.cap };
        if classes.len() > most {
            return Vec::new();
        }
        classes.into_iter().map(str::to_string).collect()
    }

    /// The entries of the dict `name` means at `site`: the innermost
    /// scope's, else one an import brings.
    fn dict(&self, name: &str, site: u32) -> Vec<&KeyedObject> {
        let here = |o: &&KeyedObject| {
            o.container == name && o.start_byte <= site && site < o.end_byte
        };
        let head = name.split('.').next().unwrap_or(name);
        let own = self
            .facts
            .keyed_objects
            .iter()
            .filter(here)
            .min_by_key(|o| o.end_byte - o.start_byte);
        if let Some(own) = own {
            if own.module_level && self.locals.binds(head, site) {
                return Vec::new();
            }
            return self
                .facts
                .keyed_objects
                .iter()
                .filter(here)
                .filter(|o| (o.start_byte, o.end_byte) == (own.start_byte, own.end_byte))
                .collect();
        }
        if head == "self" || self.locals.binds(head, site) {
            return Vec::new();
        }
        for i in &self.facts.imports {
            if i.scope.is_some_and(|(s, e)| site < s || e <= site) {
                continue;
            }
            match i.kind.as_str() {
                "from-import" => {
                    for item in i.alias.split(',') {
                        let item = item.trim().trim_matches(['(', ')']).trim();
                        let (orig, local) = item
                            .split_once(" as ")
                            .map_or((item, item), |(o, l)| (o.trim(), l.trim()));
                        if local == name {
                            return self.keyed.imported(self.path, i.path.trim(), orig);
                        }
                        // `from pkg import reg` then `reg.AGENTS`.
                        if let Some(field) =
                            name.strip_prefix(local).and_then(|r| r.strip_prefix('.'))
                            && !local.is_empty()
                        {
                            let spec = i.path.trim();
                            let dot = if spec.ends_with('.') { "" } else { "." };
                            let module = format!("{spec}{dot}{orig}");
                            return self.keyed.imported(self.path, &module, field);
                        }
                    }
                }
                "import" => {
                    let local = if i.alias.trim().is_empty() {
                        i.path.trim()
                    } else {
                        i.alias.trim()
                    };
                    if let Some(field) =
                        name.strip_prefix(local).and_then(|r| r.strip_prefix('.'))
                        && !field.contains('.')
                    {
                        return self.keyed.imported(self.path, i.path.trim(), field);
                    }
                }
                _ => {}
            }
        }
        Vec::new()
    }

    /// The class at the end of an attribute chain, when each hop is a field
    /// some class declares or constructs. The base is `self` (the method's
    /// own fields) or a parameter annotated with a class.
    fn chain(&self, recv: &str, site: u32) -> Option<String> {
        let (base, rest) = recv.split_once('.')?;
        let (mut ty, hops) = if base == "self" {
            let (first, hops) = rest.split_once('.')?;
            let var = format!("self.{first}");
            let start = |b: u32| {
                self.facts
                    .definitions
                    .iter()
                    .find(|d| {
                        d.start_byte == b && d.start_byte <= site && site < d.end_byte
                    })
                    .map(|d| d.end_byte - d.start_byte)
            };
            let t = self
                .facts
                .local_types
                .iter()
                .filter(|t| t.var_name == var && !t.type_name.is_empty())
                .filter_map(|t| Some((start(t.scope_byte)?, &t.type_name)))
                .min_by_key(|(w, _)| *w)?;
            (t.1.clone(), hops)
        } else {
            let b = self
                .locals
                .binding_decl_at(base, site)
                .filter(|b| b.param)?;
            let (_, _, _, ty) = self
                .params
                .iter()
                .filter(|(s, e, n, _)| n == base && *s <= b.start && b.start < *e)
                .min_by_key(|(s, e, _, _)| e - s)?;
            (ty.clone(), rest)
        };
        for hop in hops.split('.') {
            let class = ty.rsplit('.').next().unwrap_or(&ty);
            let next = self.fields.get(class)?.get(hop)?;
            if self
                .keyed
                .conflicting
                .contains(&(class.to_string(), hop.to_string()))
            {
                return None;
            }
            ty = next.clone();
        }
        ty.rsplit('.')
            .next()
            .is_some_and(|t| {
                t.starts_with(|c: char| c.is_uppercase())
                    && !cgg_core::stdlib::PY_OPEN_TYPES.contains(&t)
            })
            .then_some(ty)
    }
}

/// Types `facts`' chained and keyed receivers. A key cgg cannot read gives
/// the call one record per class, never more than `cap`.
pub fn type_receivers(
    facts: &mut FileFacts,
    fields: &HashMap<String, HashMap<String, String>>,
    keyed: &KeyedIndex,
    cap: usize,
) {
    if facts.language != "python" {
        return;
    }
    let written = |r: &RefRecord| -> Option<String> {
        let recv = if r.receiver_hint == VALUE_REF_HINT {
            r.receiver_module.as_deref()?
        } else if r.typed_receiver || r.retyped_receiver {
            return None;
        } else {
            r.receiver_hint.as_str()
        };
        (recv.contains('.') || recv.ends_with(']')).then(|| recv.to_string())
    };
    let wanted: Vec<(usize, String)> = facts
        .references
        .iter()
        .enumerate()
        .filter_map(|(i, r)| Some((i, written(r)?)))
        .collect();
    if wanted.is_empty() {
        return;
    }
    let reader = Reader {
        path: &facts.path,
        facts,
        locals: crate::scope::FileLocals::build(facts),
        params: facts
            .definitions
            .iter()
            .filter(|d| d.signature_hint.contains(':'))
            .flat_map(|d| {
                crate::type_hints::collect_param_types(d, "python")
                    .into_iter()
                    .map(|(_, n, t)| (d.start_byte, d.end_byte, n, t))
            })
            .collect(),
        fields,
        keyed,
        cap,
    };
    let typed: Vec<(usize, String, Vec<String>)> = wanted
        .into_iter()
        .filter_map(|(i, recv)| {
            let r = &facts.references[i];
            // The plugin typed this registrar argument already.
            if facts
                .scoped_types
                .iter()
                .any(|t| t.name == recv && t.start_byte == r.site_byte)
            {
                return None;
            }
            let classes = reader.classes(&recv, r.site_byte);
            (!classes.is_empty()).then_some((i, recv, classes))
        })
        .collect();
    for (i, recv, classes) in typed {
        for (n, class) in classes.into_iter().enumerate() {
            let mut r = facts.references[i].clone();
            if r.receiver_hint == VALUE_REF_HINT {
                // The registrar matcher reads the type by the receiver's
                // name at the site: one name per class.
                let name = if n == 0 {
                    recv.clone()
                } else {
                    format!("{recv}#{n}")
                };
                facts.scoped_types.push(cgg_core::ScopedType {
                    name: name.clone(),
                    type_name: class,
                    start_byte: r.site_byte,
                    end_byte: r.site_byte + 1,
                });
                r.receiver_module = Some(name);
            } else {
                facts
                    .written_receivers
                    .push((r.site_byte, r.name.clone(), recv.clone()));
                r.receiver_hint = class;
                r.typed_receiver = true;
                r.weak_receiver_type = true;
            }
            if n == 0 {
                facts.references[i] = r;
            } else {
                facts.references.push(r);
            }
        }
    }
}
