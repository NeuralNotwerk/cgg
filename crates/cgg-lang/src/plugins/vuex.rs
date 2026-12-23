//! Vuex stores and the actions and mutations a file calls by name
//! (`store.dispatch('user/login')`, `commit('SET_USER')`), for
//! `cgg_resolve::vuex`.

use cgg_core::{FileFacts, TsHiding, VuexCall, VuexOn};
use tree_sitter::Node;

use super::js_objects::{is_function, path_of, unwrap};

fn text<'s>(n: Node, source: &'s [u8]) -> &'s str {
    n.utf8_text(source).unwrap_or("")
}

/// Fills [`FileFacts::vuex`]. The store options were read with the file's
/// object literals; run after imports and [`FileFacts::ts_hiding`].
pub(crate) fn collect(root: Node, source: &[u8], facts: &mut FileFacts) {
    let mut vuex = facts.vuex.take().unwrap_or_default();
    if !facts.imports.iter().any(|i| i.path.trim() == "vuex") {
        vuex.stores.clear();
    }
    let Ok(src) = std::str::from_utf8(source) else {
        return;
    };
    let calls = src.contains("commit(") || src.contains("dispatch(");
    if !calls && vuex.stores.is_empty() {
        return;
    }
    if !vuex.stores.is_empty() && src.contains("require.context") {
        vuex.module_dirs = module_dirs(root, source);
    }
    if calls {
        let mut stack = vec![root];
        let mut cursor = root.walk();
        while let Some(n) = stack.pop() {
            if n.kind() == "call_expression" {
                vuex.calls.extend(call(n, source, &facts.ts_hiding));
            }
            crate::push_named_children(&mut stack, n, &mut cursor);
        }
        vuex.calls.sort_by_key(|c| c.site_byte);
    }
    if !vuex.stores.is_empty() || !vuex.calls.is_empty() {
        facts.vuex = Some(vuex);
    }
}

/// A string literal with nothing to compute in it.
fn literal<'s>(n: Node, source: &'s [u8]) -> Option<&'s str> {
    let t = text(n, source);
    let inner = match n.kind() {
        "string" => t.get(1..t.len().checked_sub(1)?)?,
        "template_string" if !t.contains("${") => t.get(1..t.len().checked_sub(1)?)?,
        _ => return None,
    };
    (!inner.is_empty() && !inner.contains('\\')).then_some(inner)
}

fn call(n: Node, source: &[u8], hiding: &[TsHiding]) -> Option<VuexCall> {
    let callee = n.child_by_field_name("function")?;
    let (verb, object) = match callee.kind() {
        "identifier" => (callee, None),
        "member_expression" => (
            callee.child_by_field_name("property")?,
            Some(callee.child_by_field_name("object")?),
        ),
        _ => return None,
    };
    let commit = match text(verb, source) {
        "commit" => true,
        "dispatch" => false,
        _ => return None,
    };
    let args = n.child_by_field_name("arguments")?;
    let name = literal(args.named_child(0)?, source)?.to_string();
    let on = match object {
        None => {
            VuexOn::Context(action_object(n, text(verb, source), true, source, hiding)?)
        }
        Some(o) => {
            let path = path_of(o, source)?;
            let context = match path.as_slice() {
                [one] => action_object(n, one, false, source, hiding),
                _ => None,
            };
            match context {
                Some(at) => VuexOn::Context(at),
                None => VuexOn::Store(path.join(".")),
            }
        }
    };
    Some(VuexCall {
        site_line: (n.start_position().row as u32) + 1,
        site_byte: n.start_byte() as u32,
        commit,
        name,
        root: args.named_child(2).is_some_and(|o| is_root(o, source)),
        on,
    })
}

/// `{ root: true }`.
fn is_root(o: Node, source: &[u8]) -> bool {
    let mut c = o.walk();
    o.kind() == "object"
        && o.named_children(&mut c).any(|p| {
            p.child_by_field_name("key")
                .is_some_and(|k| text(k, source) == "root")
                && p.child_by_field_name("value")
                    .is_some_and(|v| v.kind() == "true")
        })
}

/// The object literal whose key holds the function that is passed `name`
/// as its first parameter, or (`member`) as a key of it: `{ login({ commit
/// }) { commit('SET') } }`, `{ all: debounce((ctx) => ctx.commit('SET')) }`.
fn action_object(
    site: Node,
    name: &str,
    member: bool,
    source: &[u8],
    hiding: &[TsHiding],
) -> Option<u32> {
    let at = site.start_byte() as u32;
    let bound = hiding
        .iter()
        .filter(|h| h.name == name && h.start_byte <= at && at < h.end_byte)
        .max_by_key(|h| (h.start_byte, std::cmp::Reverse(h.end_byte)))?;
    let mut f = site;
    // The function whose parameter that is.
    let first = loop {
        f = f.parent()?;
        if !(is_function(f.kind()) || f.kind() == "method_definition")
            || f.end_byte() as u32 != bound.end_byte
        {
            continue;
        }
        if let Some(p) = f
            .child_by_field_name("parameter")
            .filter(|p| p.start_byte() as u32 == bound.start_byte)
        {
            break p;
        }
        let list = f
            .child_by_field_name("parameters")
            .filter(|p| p.start_byte() as u32 == bound.start_byte)?;
        let p = list.named_child(0)?;
        break p.child_by_field_name("pattern").unwrap_or(p);
    };
    let passed = match (member, first.kind()) {
        (false, "identifier") => text(first, source) == name,
        (true, "object_pattern") => {
            let mut c = first.walk();
            first.named_children(&mut c).any(|k| {
                k.kind() == "shorthand_property_identifier_pattern"
                    && text(k, source) == name
            })
        }
        _ => false,
    };
    if !passed {
        return None;
    }
    let (key, object) = holder(f)?;
    // `logout: { root: true, handler(ctx) {…} }`: the key above.
    let object = match text(key, source) {
        "handler" => holder(object).map_or(object, |(_, o)| o),
        _ => object,
    };
    Some(object.start_byte() as u32)
}

/// The key a value (or the function `key() {…}`) is under, through calls
/// it is an argument of, and the object literal the key is in.
fn holder(value: Node<'_>) -> Option<(Node<'_>, Node<'_>)> {
    let mut n = value;
    let mut key = n.child_by_field_name("name");
    loop {
        let p = n.parent()?;
        match p.kind() {
            "object" => return Some((key?, p)),
            "pair" => key = p.child_by_field_name("key"),
            "arguments" | "call_expression" | "parenthesized_expression" => {}
            _ => return None,
        }
        n = p;
    }
}

/// The modules webpack collects, each under its file's name:
///
/// ```js
/// const files = require.context('./modules', true, /\.js$/)
/// const modules = files.keys().reduce((modules, modulePath) => {
///   const moduleName = modulePath.replace(/^\.\/(.*)\.\w+$/, '$1')
///   modules[moduleName] = files(modulePath).default
///   return modules
/// }, {})
/// ```
fn module_dirs(root: Node, source: &[u8]) -> Vec<(String, String)> {
    let mut contexts: Vec<(&str, &str)> = Vec::new();
    let mut out = Vec::new();
    let mut c = root.walk();
    for stmt in root.named_children(&mut c) {
        if !matches!(stmt.kind(), "lexical_declaration" | "variable_declaration") {
            continue;
        }
        let mut k = stmt.walk();
        for d in stmt.named_children(&mut k) {
            let (Some(name), Some(value)) = (
                d.child_by_field_name("name"),
                d.child_by_field_name("value").map(unwrap),
            ) else {
                continue;
            };
            let (Some(f), Some(args)) = (
                value.child_by_field_name("function"),
                value.child_by_field_name("arguments"),
            ) else {
                continue;
            };
            let name = text(name, source);
            if text(f, source) == "require.context" {
                let dir = args.named_child(0).and_then(|a| literal(a, source));
                let deep = args.named_child(1).is_some_and(|a| a.kind() == "true");
                let js = args
                    .named_child(2)
                    .is_some_and(|a| text(a, source) == r"/\.js$/");
                if let Some(dir) = dir.filter(|d| deep && js && d.starts_with('.')) {
                    contexts.push((name, dir));
                }
                continue;
            }
            let of = text(f, source).strip_suffix(".keys().reduce");
            let Some((_, dir)) = contexts.iter().find(|(c, _)| Some(*c) == of) else {
                continue;
            };
            let body = text(args, source);
            if body.contains(r"/^\.\/(.*)\.\w+$/") && body.contains(".default") {
                out.push((name.to_string(), dir.to_string()));
            }
        }
    }
    out
}
