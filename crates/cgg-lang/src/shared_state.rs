//! Shared-state links in JavaScript and TypeScript (`--shared-state-edges`):
//! code that writes a store under a key, and code that reads that key, have
//! no call between them. This records both sides as view refs
//! (`state-write`, `state-read`), `name` the key, `detail` the family
//! (`query` or `action`); `cgg_resolve::frameworks::shared_state` links
//! each writer to each reader of the same key and family.
//!
//! - TanStack/react-query (`query`): `setQueryData`, `invalidateQueries`,
//!   `refetchQueries`, `resetQueries`, `removeQueries` and
//!   `cancelQueries` write; `useQuery`, `useInfiniteQuery`,
//!   `useSuspenseQuery`, `useQueries` members, `fetchQuery`,
//!   `prefetchQuery`, `ensureQueryData` and `getQueryData` read. The key
//!   is the first element of the query key (`['todos', id]` is `todos`,
//!   since invalidating `['todos']` reaches every `['todos', …]` query), a
//!   string, or a constant or member path as written (`TODOS`,
//!   `todoKeys.all`), given directly or as `{ queryKey: … }`.
//! - Redux (`action`): an object `{ type: K }` passed to `dispatch`/`put`/
//!   `next`, or returned by a function (an action creator), writes `K`; a
//!   `case K:` of a `switch (action.type)` (also `fooAction.type`, never
//!   any other `.type`: an enum switch is not a reducer) reads it, as
//!   does a `createSlice({ name: 's', reducers: { add(…) } })` reducer
//!   (key `s/add`, written by `dispatch(add(…))` or
//!   `dispatch(slice.actions.add(…))`, recorded as key `add` with
//!   `slice=1` and matched to any slice reducer named `add`); redux-saga's
//!   `takeEvery`/`takeLatest`/`takeLeading`/`take`(`K`, saga) reads `K` in
//!   the saga function named. `K` is a string or a name as written
//!   (`ADD_TODO`, `types.ADD`, `addTodo.type` → `addTodo`).
//!
//! A ref's `site_byte` is where the write or read is written; for a slice
//! reducer and a saga it is the byte of the function that handles it
//! (`detail` `at=fn`), so the reader is that function.

use cgg_core::{FileFacts, ViewRef};
use tree_sitter::Node;

pub const WRITE_KIND: &str = "state-write";
pub const READ_KIND: &str = "state-read";

const QUERY_WRITES: &[&str] = &[
    "setQueryData",
    "setQueriesData",
    "invalidateQueries",
    "refetchQueries",
    "resetQueries",
    "removeQueries",
    "cancelQueries",
];
const QUERY_READS: &[&str] = &[
    "useQuery",
    "useInfiniteQuery",
    "useSuspenseQuery",
    "useSuspenseInfiniteQuery",
    "fetchQuery",
    "prefetchQuery",
    "fetchInfiniteQuery",
    "ensureQueryData",
    "getQueryData",
    "queryOptions",
];
const DISPATCHERS: &[&str] = &["dispatch", "put", "next", "putResolve"];
const SAGA_TAKES: &[&str] = &[
    "takeEvery",
    "takeLatest",
    "takeLeading",
    "take",
    "throttle",
    "debounce",
];

/// Whether `src` is worth walking.
pub fn applies(src: &[u8]) -> bool {
    let has = |n: &[u8]| src.windows(n.len()).any(|w| w == n);
    has(b"Query")
        || has(b"dispatch")
        || has(b"createSlice")
        || has(b"type")
        || has(b"take")
}

fn text<'a>(n: Node, src: &'a [u8]) -> &'a str {
    std::str::from_utf8(&src[n.byte_range()]).unwrap_or("")
}

fn unquote(s: &str) -> Option<String> {
    let t = s.trim();
    let q = t.chars().next()?;
    (matches!(q, '\'' | '"' | '`') && t.len() >= 2 && t.ends_with(q) && !t.contains("${"))
        .then(|| t[1..t.len() - 1].to_string())
}

/// A key as written: a string's value, or a name/member path.
fn key_of(n: Node, src: &[u8]) -> Option<String> {
    match n.kind() {
        "string" | "template_string" => unquote(text(n, src)),
        "identifier" | "member_expression" => {
            let t = text(n, src);
            // `addTodo.type` names the action creator `addTodo`.
            let t = t.strip_suffix(".type").unwrap_or(t);
            (!t.contains('(')).then(|| t.to_string())
        }
        _ => None,
    }
}

/// A query key: `['todos', id]` → `todos`, `{ queryKey: … }`, or a key.
fn query_key(n: Node, src: &[u8]) -> Option<String> {
    match n.kind() {
        "array" => key_of(n.named_child(0)?, src),
        "object" => {
            let v = pair_value(n, src, "queryKey")?;
            query_key(v, src)
        }
        "call_expression" => {
            // `todoKeys.detail(id)` → the factory path as written.
            let f = n.child_by_field_name("function")?;
            key_of(f, src)
        }
        _ => key_of(n, src),
    }
}

/// The value of property `key` in an object literal.
fn pair_value<'t>(obj: Node<'t>, src: &[u8], key: &str) -> Option<Node<'t>> {
    let mut c = obj.walk();
    obj.named_children(&mut c)
        .filter(|p| p.kind() == "pair")
        .find(|p| {
            p.child_by_field_name("key")
                .is_some_and(|k| text(k, src).trim_matches(['"', '\'']) == key)
        })
        .and_then(|p| p.child_by_field_name("value"))
}

fn args<'t>(call: Node<'t>) -> Vec<Node<'t>> {
    let Some(a) = call.child_by_field_name("arguments") else {
        return Vec::new();
    };
    let mut c = a.walk();
    a.named_children(&mut c)
        .filter(|n| n.kind() != "comment")
        .collect()
}

/// The callee's last name: `qc.setQueryData` → `setQueryData`.
fn callee_name<'a>(call: Node, src: &'a [u8]) -> Option<&'a str> {
    let f = call.child_by_field_name("function")?;
    match f.kind() {
        "identifier" => Some(text(f, src)),
        "member_expression" => f.child_by_field_name("property").map(|p| text(p, src)),
        _ => None,
    }
}

/// A function definition's name node (declaration, method, or a
/// variable/property whose value is a function).
fn function_named<'t>(root: Node<'t>, src: &[u8], name: &str) -> Option<Node<'t>> {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        let hit = match n.kind() {
            "function_declaration"
            | "generator_function_declaration"
            | "method_definition" => n
                .child_by_field_name("name")
                .is_some_and(|x| text(x, src) == name),
            "variable_declarator" => {
                n.child_by_field_name("name")
                    .is_some_and(|x| text(x, src) == name)
                    && n.child_by_field_name("value").is_some_and(|v| {
                        matches!(
                            v.kind(),
                            "function_expression"
                                | "arrow_function"
                                | "generator_function"
                        )
                    })
            }
            _ => false,
        };
        if hit {
            return Some(n);
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    None
}

pub fn collect(tree: &tree_sitter::Tree, src: &[u8], facts: &mut FileFacts) {
    let root = tree.root_node();
    let mut out: Vec<ViewRef> = Vec::new();
    let mut push = |kind: &str, key: String, at: Node, family: &str, extra: &str| {
        if key.is_empty() {
            return;
        }
        out.push(ViewRef {
            kind: kind.into(),
            name: key,
            site_line: at.start_position().row as u32 + 1,
            site_byte: at.start_byte() as u32,
            detail: format!("family={family}{extra}"),
        });
    };
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "call_expression" => {
                let name = callee_name(n, src).unwrap_or("");
                let a = args(n);
                if QUERY_WRITES.contains(&name) || QUERY_READS.contains(&name) {
                    if let Some(k) = a.first().and_then(|x| query_key(*x, src)) {
                        let kind = if QUERY_WRITES.contains(&name) {
                            WRITE_KIND
                        } else {
                            READ_KIND
                        };
                        push(kind, k, n, "query", "");
                    }
                } else if DISPATCHERS.contains(&name) {
                    match a.first() {
                        Some(o) if o.kind() == "object" => {
                            if let Some(k) =
                                pair_value(*o, src, "type").and_then(|v| key_of(v, src))
                            {
                                push(WRITE_KIND, k, n, "action", "");
                            }
                        }
                        // `dispatch(add(x))` / `dispatch(slice.actions.add(x))`.
                        Some(c) if c.kind() == "call_expression" => {
                            if let Some(k) = callee_name(*c, src) {
                                push(WRITE_KIND, k.to_string(), n, "action", "\nslice=1");
                            }
                        }
                        _ => {}
                    }
                } else if SAGA_TAKES.contains(&name) && a.len() >= 2 {
                    // `takeEvery(K, saga)`: the saga reads K.
                    let k = key_of(a[0], src);
                    let saga = a[a.len() - 1];
                    if let (Some(k), "identifier") = (k, saga.kind())
                        && let Some(f) = function_named(root, src, text(saga, src))
                    {
                        push(READ_KIND, k, f, "action", "\nat=fn");
                    }
                } else if name == "createSlice"
                    && let Some(o) = a.first().filter(|o| o.kind() == "object")
                    && let Some(reducers) =
                        pair_value(*o, src, "reducers").filter(|r| r.kind() == "object")
                {
                    let mut c = reducers.walk();
                    for m in reducers.named_children(&mut c) {
                        let (key, at) = match m.kind() {
                            "method_definition" => (m.child_by_field_name("name"), m),
                            "pair" => (
                                m.child_by_field_name("key"),
                                m.child_by_field_name("value").unwrap_or(m),
                            ),
                            _ => continue,
                        };
                        if let Some(k) = key {
                            let k = text(k, src).trim_matches(['"', '\'']).to_string();
                            push(READ_KIND, k, at, "action", "\nslice=1\nat=fn");
                        }
                    }
                }
            }
            // An action creator: `return { type: K, … }` / `() => ({ type: K })`.
            "return_statement" | "arrow_function" => {
                let v = if n.kind() == "return_statement" {
                    n.named_child(0)
                } else {
                    n.child_by_field_name("body")
                };
                let v = v.map(|v| {
                    if v.kind() == "parenthesized_expression" {
                        v.named_child(0).unwrap_or(v)
                    } else {
                        v
                    }
                });
                if let Some(o) = v.filter(|v| v.kind() == "object")
                    && let Some(k) =
                        pair_value(o, src, "type").and_then(|t| key_of(t, src))
                {
                    push(WRITE_KIND, k, o, "action", "");
                }
            }
            // A reducer: `switch (action.type) { case K: … }`.
            "switch_statement" => {
                let disc = n
                    .child_by_field_name("value")
                    .map(|v| text(v, src).trim_matches(['(', ')', ' ']).to_string())
                    .unwrap_or_default();
                if (disc == "action.type"
                    || disc.ends_with("Action.type")
                    || disc.ends_with("_action.type"))
                    && let Some(body) = n.child_by_field_name("body")
                {
                    let mut c = body.walk();
                    for case in body
                        .named_children(&mut c)
                        .filter(|x| x.kind() == "switch_case")
                    {
                        if let Some(k) = case
                            .child_by_field_name("value")
                            .and_then(|v| key_of(v, src))
                        {
                            push(READ_KIND, k, case, "action", "");
                        }
                    }
                }
            }
            _ => {}
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    out.sort_by_key(|v| (v.site_byte, v.kind.clone(), v.name.clone()));
    out.dedup();
    facts.view_refs.extend(out);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(src: &str) -> Vec<(String, String, String)> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_javascript::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        let mut f = FileFacts::new(cgg_core::FileId::new(0), "x.js".into(), "javascript");
        collect(&tree, src.as_bytes(), &mut f);
        f.view_refs
            .iter()
            .map(|v| (v.kind.clone(), v.name.clone(), v.detail.clone()))
            .collect()
    }

    #[test]
    fn writers_and_readers_of_each_family() {
        let got = refs(
            "function useTodos() { return useQuery({ queryKey: ['todos', 1], queryFn: f }); }\n\
             function save(qc) { qc.invalidateQueries({ queryKey: ['todos'] }); qc.setQueryData(TODO_KEY, 1); }\n\
             function addTodo(t) { return { type: ADD_TODO, t }; }\n\
             function reducer(s, action) { switch (action.type) { case ADD_TODO: return s; case 'x/clear': return s; default: return s; } }\n\
             function* watch() { yield takeEvery('x/clear', clearSaga); }\n\
             function* clearSaga() { yield put({ type: 'done' }); }\n\
             const slice = createSlice({ name: 'x', reducers: { clear(state) {}, reset: (s) => s } });\n\
             function ui(dispatch) { dispatch(slice.actions.clear()); dispatch({ type: 'x/clear' }); }\n",
        );
        let has = |k: &str, n: &str| got.iter().any(|(a, b, _)| a == k && b == n);
        assert!(has(READ_KIND, "todos"), "{got:?}");
        assert!(has(WRITE_KIND, "todos"), "{got:?}");
        assert!(has(WRITE_KIND, "TODO_KEY"), "{got:?}");
        assert!(has(WRITE_KIND, "ADD_TODO"), "{got:?}");
        assert!(has(READ_KIND, "ADD_TODO"), "{got:?}");
        assert!(has(READ_KIND, "x/clear"), "{got:?}");
        assert!(has(WRITE_KIND, "x/clear"), "{got:?}");
        assert!(has(WRITE_KIND, "done"), "{got:?}");
        assert!(
            has(READ_KIND, "clear") && has(READ_KIND, "reset"),
            "{got:?}"
        );
        assert!(has(WRITE_KIND, "clear"), "{got:?}");
        assert_eq!(
            got.iter()
                .filter(|(a, b, _)| a == READ_KIND && b == "x/clear")
                .count(),
            2
        );
    }
}
