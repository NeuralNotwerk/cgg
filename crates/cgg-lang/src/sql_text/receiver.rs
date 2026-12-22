//! Which SQL library a call's receiver belongs to.
//!
//! Several rows can read one call: `execute` is a method of sqlite3,
//! psycopg2 and SQLAlchemy, and `` sql`…` `` a tag of postgres and Drizzle.
//! When a file admits more than one, the receiver decides
//! ([`Receivers::libraries`]): its head is followed through the file's
//! bindings (`crate::receiver_bindings`), parameter types and field
//! declarations to a name one of the libraries' imports binds. With no
//! answer the first row in table order stands.
//!
//! The same reading admits a library whose only import is of its errors
//! (`sql_text::brings_client`): never on the import alone, only for a call
//! through a driver's own object ([`Receivers::is_driver_object`]).

use std::cell::OnceCell;
use std::collections::HashMap;

use cgg_core::ReceiverBinding;
use cgg_core::facts::ImportRecord;
use cgg_core::stdlib::{
    SQL_DRIVER_CURSOR_NAMES, SQL_DRIVER_HANDOVER_METHODS, SQL_DRIVER_OBJECT_METHODS,
    SqlTextApi,
};
use tree_sitter::{Node, Tree};

use super::{enclosing_function, import_matches, text};

/// How many bindings a receiver is followed through.
const MAX_HOPS: u8 = 6;

pub(super) struct Receivers<'a> {
    lang: &'a str,
    tree: &'a Tree,
    src: &'a [u8],
    imports: &'a [ImportRecord],
    apis: &'a [&'static SqlTextApi],
    /// The file's bindings, read when a receiver first needs them.
    bindings: OnceCell<HashMap<String, Vec<ReceiverBinding>>>,
}

/// What a name holds.
enum Held {
    /// A value or a type, as written, and where.
    Text(String, usize),
    /// Bound to something no reading follows.
    Opaque,
}

impl<'a> Receivers<'a> {
    pub(super) fn new(
        lang: &'a str,
        tree: &'a Tree,
        src: &'a [u8],
        imports: &'a [ImportRecord],
        apis: &'a [&'static SqlTextApi],
    ) -> Self {
        Receivers {
            lang,
            tree,
            src,
            imports,
            apis,
            bindings: OnceCell::new(),
        }
    }

    /// The libraries `receiver`, written at byte `at`, traces to; empty
    /// when nothing in the file says.
    pub(super) fn libraries(&self, receiver: &str, at: usize) -> Vec<&'static str> {
        let mut found = Vec::new();
        self.follow(receiver, at, MAX_HOPS, &mut |path| {
            if calls_of(path).any(|m| SQL_DRIVER_HANDOVER_METHODS.contains(&m.as_str())) {
                return true;
            }
            found = self.imported(path);
            !found.is_empty()
        });
        found
    }

    /// Whether `receiver` is an object only a database driver hands out:
    /// what a `cursor()`, `createStatement()` or `getConnection()` returned
    /// (`stdlib::SQL_DRIVER_OBJECT_METHODS`), or a name DB-API
    /// code gives a cursor. An ORM session is neither.
    pub(super) fn is_driver_object(&self, receiver: &str, at: usize) -> bool {
        let made = |written: &str| {
            calls_of(written).any(|m| SQL_DRIVER_OBJECT_METHODS.contains(&m.as_str()))
        };
        let mut found = false;
        self.follow(receiver, at, MAX_HOPS, &mut |written| {
            found = made(written);
            found
        });
        found
            || self.lang == "python"
                && head_path(receiver)
                    .last()
                    .is_some_and(|n| SQL_DRIVER_CURSOR_NAMES.contains(&n.as_str()))
    }

    /// Hand `accept` the receiver, then what each name on the way holds,
    /// until it says it has its answer.
    fn follow(
        &self,
        written: &str,
        at: usize,
        hops: u8,
        accept: &mut dyn FnMut(&str) -> bool,
    ) {
        if accept(written) || hops == 0 {
            return;
        }
        let path = head_path(written);
        let Some(head) = path.first() else { return };
        let member = path.get(1).map(|m| format!("this.{m}"));
        let held = if matches!(head.as_str(), "self" | "this" | "cls") {
            member.and_then(|m| self.member(&m))
        } else if written.trim_start().starts_with('@') {
            self.member(&format!("this.{head}"))
        } else {
            self.held(head, at)
                // `s.db` through a Go or Rust receiver, a field of a
                // parameter's type.
                .filter(|h| !matches!(h, Held::Opaque))
                .or_else(|| member.and_then(|m| self.member(&m)))
                .or_else(|| self.member(&format!("this.{head}")))
        };
        if let Some(Held::Text(value, at)) = held
            && value != written
        {
            self.follow(&value, at, hops - 1, accept);
        }
    }

    /// The bindings of one target, in source order.
    fn bindings(&self, target: &str) -> &[ReceiverBinding] {
        self.bindings
            .get_or_init(|| {
                let mut by_target: HashMap<String, Vec<ReceiverBinding>> = HashMap::new();
                for b in crate::receiver_bindings::collect(self.lang, self.tree, self.src)
                {
                    by_target.entry(b.target.clone()).or_default().push(b);
                }
                by_target
            })
            .get(target)
            .map_or(&[], Vec::as_slice)
    }

    /// What the plain name `name` holds at `at`: its last binding before
    /// `at` in the innermost function binding it, a parameter's type, else
    /// the one module-level binding.
    fn held(&self, name: &str, at: usize) -> Option<Held> {
        let named = self.bindings(name);
        let root = self.tree.root_node();
        let mut scope = enclosing_function(root, at);
        while let Some(f) = scope {
            let range = f.byte_range();
            if let Some(b) = named.iter().rfind(|b| {
                range.contains(&(b.byte as usize)) && b.end_byte as usize <= at
            }) {
                return Some(held_by(b));
            }
            if let Some(ty) = self.parameter_type(f, name) {
                return Some(ty);
            }
            scope = f
                .parent()
                .and_then(|p| enclosing_function(root, p.start_byte()))
                .filter(|p| p.id() != f.id() && p.start_byte() < f.start_byte());
        }
        let top: Vec<&ReceiverBinding> = named
            .iter()
            .filter(|b| enclosing_function(root, b.byte as usize).is_none())
            .collect();
        match top.as_slice() {
            [] => None,
            [b] => Some(held_by(b)),
            _ => Some(Held::Opaque),
        }
    }

    /// What the field `key` (`this.db`) holds: a declared type, or the one
    /// value written to it.
    fn member(&self, key: &str) -> Option<Held> {
        let of: Vec<&ReceiverBinding> = self
            .bindings(key)
            .iter()
            .filter(|b| !(b.value.is_empty() && b.declared.is_empty()))
            .collect();
        let first = of
            .iter()
            .find(|b| !b.declared.is_empty())
            .or_else(|| of.first())?;
        let same = of.iter().all(|b| {
            b.declared == first.declared
                && (!first.declared.is_empty() || b.value == first.value)
                || b.declared.is_empty() && !first.declared.is_empty()
        });
        Some(if same { held_by(first) } else { Held::Opaque })
    }

    /// The declared type of `f`'s parameter `name`; `Opaque` when it has
    /// none.
    fn parameter_type(&self, f: Node, name: &str) -> Option<Held> {
        let list = f.child_by_field_name("parameters").or_else(|| {
            let mut c = f.walk();
            f.named_children(&mut c)
                .find(|n| n.kind().contains("parameter"))
        })?;
        let mut c = list.walk();
        for p in list.named_children(&mut c) {
            let ty = p.child_by_field_name("type").or_else(|| {
                let mut c = p.walk();
                p.named_children(&mut c)
                    .find(|n| n.kind().ends_with("type") || n.kind() == "type_identifier")
            });
            let written = text(p, self.src);
            let names = match ty {
                // The type names types; what is left names the parameter.
                Some(t) => {
                    let (a, b) = (t.start_byte() - p.start_byte(), t.end_byte());
                    format!("{} {}", &written[..a], &written[b - p.start_byte()..])
                }
                None => written.to_string(),
            };
            if words(&names).any(|w| w == name) {
                return Some(match ty {
                    Some(t) => Held::Text(text(t, self.src).to_string(), f.start_byte()),
                    None => Held::Opaque,
                });
            }
        }
        None
    }

    /// The libraries whose import binds the head of `written` (`asyncpg` of
    /// `asyncpg.connect(…)`, `Connection` of `java.sql.Connection`), or
    /// which it names outright (`PG.connect`, `Postgrex.query`); for a type,
    /// any name in it (`Optional[asyncpg.Pool]`).
    fn imported(&self, written: &str) -> Vec<&'static str> {
        let heads = heads_of(written);
        let mut out: Vec<&'static str> = Vec::new();
        for i in self.imports {
            let bound = bound_names(i);
            if !heads.iter().any(|h| bound.iter().any(|b| b == h)) {
                continue;
            }
            for a in self.apis {
                if a.detect.iter().any(|p| import_matches(&i.path, p))
                    && !out.contains(&a.library)
                {
                    out.push(a.library);
                }
            }
        }
        if out.is_empty() {
            for a in self.apis {
                if heads.iter().any(|h| {
                    h.starts_with(char::is_uppercase)
                        && a.detect.iter().any(|p| h.eq_ignore_ascii_case(p))
                }) && !out.contains(&a.library)
                {
                    out.push(a.library);
                }
            }
        }
        out
    }
}

fn held_by(b: &ReceiverBinding) -> Held {
    let written = if b.declared.is_empty() {
        &b.value
    } else {
        &b.declared
    };
    if written.is_empty() {
        Held::Opaque
    } else {
        Held::Text(written.clone(), b.byte as usize)
    }
}

fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
}

/// `written` with its keywords and address or reference marks off, argument
/// lists written `(…)`.
fn chain(written: &str) -> String {
    let normal = crate::receiver_bindings::normalize_value(written);
    let mut t = normal.as_str();
    loop {
        t = t.trim_start_matches(['(', '&', '*', '$', '@', '!', '?', ' ', ':']);
        let Some(rest) = ["await ", "new ", "mut ", "const ", "yield ", "try "]
            .iter()
            .find_map(|k| t.strip_prefix(k))
        else {
            return t.replace("->", ".").replace("::", ".");
        };
        t = rest;
    }
}

/// The member path a chain starts with: `self`, `db` of
/// `self.db.cursor(…)`.
fn head_path(written: &str) -> Vec<String> {
    let c = chain(written);
    c.split(['(', '[', '{', '<', ' '])
        .next()
        .unwrap_or("")
        .split('.')
        .map(|s| s.trim_matches(['?', '!', '$', '\\']).to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// The names `written` could be a library by: a chain's head, and the head
/// of every path a generic or union type holds.
fn heads_of(written: &str) -> Vec<String> {
    let mut out: Vec<String> = head_path(written).into_iter().take(1).collect();
    // A call's arguments are not its type.
    if !written.contains('(') {
        for path in written.split(|c: char| {
            !(c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '\\'))
        }) {
            let head = path.split(['.', ':', '\\']).find(|s| !s.is_empty());
            out.extend(head.map(str::to_string));
        }
    }
    out
}

/// The methods called along a chain: `cursor` of `self.conn.cursor(…)`.
fn calls_of(written: &str) -> impl Iterator<Item = String> {
    let c = chain(written);
    let mut out = Vec::new();
    for part in c.split('.') {
        if let Some((name, _)) = part.split_once('(') {
            out.push(name.trim().to_string());
        }
    }
    out.into_iter()
}

/// The names an import binds: its aliases, else its path's last segment (a
/// Go module's before its `/v5`).
fn bound_names(i: &ImportRecord) -> Vec<String> {
    let clean = |s: &str| s.trim().trim_matches(['{', '}', '(', ')', ' ']).to_string();
    if !i.alias.trim().is_empty() {
        return i
            .alias
            .split(',')
            .map(|item| {
                let item = clean(item);
                item.rsplit(" as ")
                    .next()
                    .unwrap_or(&item)
                    .trim()
                    .to_string()
            })
            .filter(|n| !n.is_empty())
            .collect();
    }
    let version = |s: &&str| {
        s.strip_prefix('v')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    i.path
        .trim()
        .trim_matches(['"', '\'', '`', ';'])
        .rsplit(['.', '/', ':', '\\'])
        .find(|s| !s.is_empty() && !version(s))
        .map(|s| vec![s.to_string()])
        .unwrap_or_default()
}
