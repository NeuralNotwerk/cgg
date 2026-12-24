//! Scala receivers that are a chain of members headed by a variable, a
//! field or a package (`a.store.log.put()`, `this.s.store.put()`,
//! `p.Config.db.get()`).
//!
//! What the head is comes from type propagation, which types a receiver
//! that is one name: [`open`] adds, for each such call, one on its head
//! alone, and [`close`] takes it back with the
//! type its receiver was given. [`settle`] then reads the rest of the chain
//! off the declared types of the members, as
//! [`crate::member_types::settle_type_members`] does for a chain headed by
//! a type.

use crate::member_types::{Members, Settled, last_segment, owner_of};
use cgg_core::{FileFacts, Graph, RefRecord};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};

/// The name of the calls [`open`] adds: `Members` judges the chain's members.
pub(crate) const HEAD: &str = "<head>";

/// The calls whose receiver is a chain, by index in the file's references,
/// each with the chain and the index of the call [`open`] added for it.
#[derive(Debug)]
pub struct Chains(Vec<(usize, String, usize)>);

/// The head of `chain`: a name, or a field of `this`.
fn head(chain: &str) -> Option<(&str, &str)> {
    let from = chain.strip_prefix("this.").map_or(0, |_| "this.".len());
    let at = from + chain[from..].find('.')?;
    let (head, rest) = (&chain[..at], &chain[at + 1..]);
    head[from..]
        .starts_with(|c: char| c.is_lowercase() || c == '_')
        .then_some((head, rest))
}

/// Ask propagation for the type of every chain's head.
pub fn open(f: &mut FileFacts) -> Chains {
    let mut out = Chains(Vec::new());
    if f.language != "scala" {
        return out;
    }
    let mut asked: Vec<RefRecord> = Vec::new();
    for (i, r) in f.references.iter().enumerate() {
        if r.typed_receiver || !r.receiver_hint.contains('.') {
            continue;
        }
        let Some(chain) = cgg_lang::receiver::member_chain(&r.receiver_hint) else {
            continue;
        };
        let Some((head, _)) = head(&chain) else {
            continue;
        };
        asked.push(RefRecord {
            name: HEAD.to_string(),
            receiver_hint: head.to_string(),
            site_line: r.site_line,
            site_byte: r.site_byte,
            ..Default::default()
        });
        let at = f.references.len() + asked.len() - 1;
        out.0.push((i, chain, at));
    }
    f.references.extend(asked);
    out
}

/// The chains of [`open`], each head replaced by its type where propagation
/// gave it one.
pub fn close(f: &mut FileFacts, chains: Chains) -> Vec<(usize, String)> {
    let Some(first) = chains.0.first().map(|c| c.2) else {
        return Vec::new();
    };
    let asked = f.references.split_off(first);
    f.written_receivers.retain(|(_, name, _)| name != HEAD);
    let mut out = Vec::new();
    for ((i, chain, _), r) in chains.0.into_iter().zip(&asked) {
        let (written, rest) = head(&chain).unwrap_or(("", ""));
        if r.receiver_hint == written {
            out.push((i, chain));
            continue;
        }
        if !r.weak_receiver_type && r.receiver_hint.starts_with(char::is_uppercase) {
            out.push((i, format!("{}.{rest}", r.receiver_hint)));
        }
    }
    out
}

/// Type each chain's receiver by what its last member is declared to be,
/// where that type is known to have the member called: any other (an alias,
/// an outside type, a subclass's narrower one) leaves the call as written.
pub fn settle(graph: &Graph, facts: &mut [FileFacts], chains: Vec<Vec<(usize, String)>>) {
    if chains.iter().all(Vec::is_empty) {
        return;
    }
    let _s = cgg_core::profile::span("resolve::scala-chains");
    let none = HashMap::new();
    let typed: Vec<Vec<(usize, String)>> = {
        let members = Members::build(graph, facts, &none);
        let jvm: HashSet<(&str, &str)> = facts
            .iter()
            .filter(|f| matches!(f.language.as_str(), "java" | "kotlin"))
            .flat_map(|f| &f.definitions)
            .filter_map(|d| Some((owner_of(d)?, d.simple_name.as_str())))
            .collect();
        facts
            .par_iter()
            .zip(&chains)
            .map(|(f, chains)| {
                let locals = crate::scope::FileLocals::build(f);
                chains
                    .iter()
                    .filter_map(|(i, chain)| {
                        let r = &f.references[*i];
                        let chain = if chain.starts_with(char::is_uppercase) {
                            chain.as_str()
                        } else {
                            let package = chain.split('.').next()?;
                            if locals.binding_decl_at(package, r.site_byte).is_some() {
                                return None;
                            }
                            let rest =
                                members.lib.scala_without_package(f.file, chain)?;
                            // `p.Outer.Config.get()`: the object itself.
                            let value = |s: &str| {
                                s.ends_with(')') || !s.starts_with(char::is_uppercase)
                            };
                            rest.split('.').any(value).then_some(rest)?
                        };
                        let Settled::Type(ty) = members.settled(f, chain) else {
                            return None;
                        };
                        let name = r.name.as_str();
                        // `jvm_calls` reads a Java type by the file's imports.
                        let imported = |ty: &str| {
                            let mut i = f.imports.iter();
                            i.any(|i| i.alias == ty || last_segment(&i.path) == ty)
                        };
                        let last = last_segment(&ty);
                        let known = members.member("scala", &ty, name).is_some()
                            || jvm.contains(&(last, name)) && imported(last)
                            || members.lib.scala_extends(f.file, &ty, name);
                        known.then_some((*i, ty))
                    })
                    .collect()
            })
            .collect()
    };
    for (f, typed) in facts.iter_mut().zip(typed) {
        for (i, ty) in typed {
            let r = &mut f.references[i];
            let written = std::mem::replace(&mut r.receiver_hint, ty);
            r.typed_receiver = true;
            f.written_receivers
                .push((r.site_byte, r.name.clone(), written));
        }
    }
}
