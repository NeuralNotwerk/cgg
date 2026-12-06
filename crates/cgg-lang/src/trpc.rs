//! tRPC routers and client calls (JS/TS), recorded as view refs.
//!
//! Server side: a router is an object handed to a call named `router`,
//! `createTRPCRouter`, `createRouter` or any `…Router` (`t.router({ … })`);
//! each property is a procedure (a chain ending in `.query(fn)`,
//! `.mutation(fn)` or `.subscription(fn)`), a nested router or plain
//! object (its key joins the path), or a name — a router or procedure
//! declared elsewhere, mounted under the key (`post: postRouter`,
//! shorthand `toggleFeatureFlag,`), or merged at the same path (`...x`,
//! `mergeRouters(a, b)`). A procedure const (`export const p =
//! authedProcedure.mutation(fn)`) is a router of one procedure at its own
//! path. Records, all with `owner=` (the const the router is assigned to,
//! empty when none) and `path=` (the path below it):
//!
//! * `trpc-procedure`: `verb=`, and `fnbyte=` (an inline resolver, minted
//!   as a `handler_at_<line>` closure when the plugin made none) or `fn=`
//!   (a named function);
//! * `trpc-mount`: `ref=` the name mounted, with `import=`/`orig=` when the
//!   file imports it (module specifier, name exported there).
//!
//! `cgg_resolve::frameworks::trpc` joins mounts across files into full
//! procedure paths and makes each procedure an entry routed by its path.
//!
//! Client side: a call `<root>.a.b.<verb>(…)` with a client verb
//! (`query`, `mutate`, `useQuery`, `useMutation`, …) is a `channel-call`
//! of protocol `trpc` keyed by its receiver path (`api.a.b`); the linker
//! matches the procedure path after the root object. Cache utilities
//! (`utils.a.b.invalidate()`) are not calls of the procedure.

use std::collections::HashMap;

use cgg_core::facts::ViewRef;
use cgg_core::{DefRecord, DefVariant, FileFacts};
use tree_sitter::Node;

use crate::channels::CALL_KIND;
use crate::plugins::registrar;

pub const PROTOCOL: &str = "trpc";
pub const SPACE: &str = "procedure";
pub const PROCEDURE_KIND: &str = "trpc-procedure";
pub const MOUNT_KIND: &str = "trpc-mount";

/// The builder verbs whose argument is a procedure's resolver.
const PROCEDURE_VERBS: &[&str] = &["query", "mutation", "subscription"];

/// Client verbs that call the procedure they are reached through:
/// vanilla, React Query, TanStack (`queryOptions`) and Next forms.
const CLIENT_VERBS: &[&str] = &[
    "query",
    "mutate",
    "subscribe",
    "useQuery",
    "useSuspenseQuery",
    "useInfiniteQuery",
    "useSuspenseInfiniteQuery",
    "useQueries",
    "useMutation",
    "useSubscription",
    "usePrefetchQuery",
    "queryOptions",
    "infiniteQueryOptions",
    "mutationOptions",
    "subscriptionOptions",
];

/// Script extensions a module specifier may omit.
const SCRIPT_EXTENSIONS: &[&str] =
    &[".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"];

/// `a/b/c.ts` without its script extension (and a trailing `/index`).
fn stem(path: &str) -> &str {
    let p = SCRIPT_EXTENSIONS
        .iter()
        .find_map(|e| path.strip_suffix(e))
        .unwrap_or(path);
    p.strip_suffix("/index").unwrap_or(p)
}

/// A relative specifier (`./x`, `../y/z`) resolved against the importing
/// file's directory.
fn resolve_relative(from: &str, spec: &str) -> Option<String> {
    if !(spec.starts_with("./") || spec.starts_with("../")) {
        return None;
    }
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for seg in spec.split('/') {
        match seg {
            "." | "" => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

/// How well a module specifier written in `from` names `file`: a relative
/// one resolves exactly (`usize::MAX`), into a directory (1) or not at all; an alias or package
/// path (`@/server/x`, `@scope/pkg/x`) scores the trailing segments it
/// shares with the file's path, extensions and `index` aside.
pub fn spec_score(from: &str, spec: &str, file: &str) -> usize {
    if let Some(abs) = resolve_relative(from, spec) {
        // A directory's barrel (`./me` re-exporting `./me/_router`)
        // names something under it.
        let abs = stem(&abs);
        return if abs == stem(file) {
            usize::MAX
        } else if file.strip_prefix(abs).is_some_and(|r| r.starts_with('/')) {
            1
        } else {
            0
        };
    }
    let spec = stem(spec);
    let file = stem(file);
    spec.rsplit('/')
        .zip(file.rsplit('/'))
        .take_while(|(a, b)| a == b && !a.is_empty())
        .count()
}

/// Whether a JS/TS file may hold tRPC routers or client calls.
pub fn applies(language: &str, src: &[u8]) -> bool {
    matches!(language, "javascript" | "typescript")
        && (src.windows(4).any(|w| w.eq_ignore_ascii_case(b"trpc"))
            // A procedure const's file may import only its builder.
            || src.windows(9).any(|w| w.eq_ignore_ascii_case(b"procedure")))
}

fn text<'s>(n: Node, src: &'s [u8]) -> &'s str {
    n.utf8_text(src).unwrap_or("")
}

/// The last name of a callee (`t.router` → `router`).
fn callee_name<'s>(call: Node, src: &'s [u8]) -> Option<&'s str> {
    let f = call.child_by_field_name("function")?;
    match f.kind() {
        "identifier" => Some(text(f, src)),
        "member_expression" => f.child_by_field_name("property").map(|p| text(p, src)),
        _ => None,
    }
}

fn is_router_call(call: Node, src: &[u8]) -> bool {
    call.kind() == "call_expression"
        && callee_name(call, src).is_some_and(|n| {
            let l = n.to_ascii_lowercase();
            l.ends_with("router") && !l.ends_with("mergerouters")
        })
}

fn is_merge_call(call: Node, src: &[u8]) -> bool {
    call.kind() == "call_expression"
        && callee_name(call, src)
            .is_some_and(|n| n.to_ascii_lowercase().ends_with("mergerouters"))
}

fn first_arg(call: Node) -> Option<Node> {
    let args = call.child_by_field_name("arguments")?;
    let mut c = args.walk();
    args.named_children(&mut c).find(|n| n.kind() != "comment")
}

fn args(call: Node) -> Vec<Node> {
    let Some(args) = call.child_by_field_name("arguments") else {
        return Vec::new();
    };
    let mut c = args.walk();
    args.named_children(&mut c)
        .filter(|n| n.kind() != "comment")
        .collect()
}

/// A procedure: `<chain>.query(fn)` (or `mutation`/`subscription`) whose
/// chain is written through something (`publicProcedure`, `t.procedure`).
fn procedure_verb<'s>(call: Node, src: &'s [u8]) -> Option<&'s str> {
    if call.kind() != "call_expression" {
        return None;
    }
    let f = call.child_by_field_name("function")?;
    if f.kind() != "member_expression" {
        return None;
    }
    let verb = text(f.child_by_field_name("property")?, src);
    PROCEDURE_VERBS.contains(&verb).then_some(verb)
}

/// Whether a procedure chain is a procedure builder's (`…Procedure`,
/// `t.procedure`): required of a procedure const outside any router.
fn chain_is_procedure(call: Node, src: &[u8]) -> bool {
    call.child_by_field_name("function")
        .and_then(|f| f.child_by_field_name("object"))
        .is_some_and(|o| text(o, src).to_ascii_lowercase().contains("procedure"))
}

fn is_function(n: Node) -> bool {
    matches!(
        n.kind(),
        "arrow_function" | "function_expression" | "function" | "generator_function"
    )
}

fn key_text(n: Node, src: &[u8]) -> String {
    registrar::unquote(text(n, src))
}

fn join(prefix: &str, key: &str) -> String {
    match (prefix.is_empty(), key.is_empty()) {
        (true, _) => key.to_string(),
        (_, true) => prefix.to_string(),
        _ => format!("{prefix}.{key}"),
    }
}

/// Local name → (module specifier, exported name) of the file's imports.
pub(crate) fn imports(root: Node, src: &[u8]) -> HashMap<String, (String, String)> {
    let mut out = HashMap::new();
    let mut c = root.walk();
    for stmt in root.named_children(&mut c) {
        let stmt = if stmt.kind() == "export_statement" {
            match stmt.child_by_field_name("source") {
                Some(_) => stmt,
                None => continue,
            }
        } else {
            stmt
        };
        if stmt.kind() != "import_statement" {
            continue;
        }
        let Some(source) = stmt.child_by_field_name("source") else {
            continue;
        };
        let spec = key_text(source, src);
        let mut stack = vec![stmt];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "import_specifier" => {
                    let name = n.child_by_field_name("name").map(|x| text(x, src));
                    let alias = n.child_by_field_name("alias").map(|x| text(x, src));
                    if let Some(name) = name {
                        out.insert(
                            alias.unwrap_or(name).to_string(),
                            (spec.clone(), name.to_string()),
                        );
                    }
                    continue;
                }
                "import_clause" => {
                    let mut cc = n.walk();
                    for k in n.named_children(&mut cc) {
                        if k.kind() == "identifier" {
                            out.insert(
                                text(k, src).to_string(),
                                (spec.clone(), "default".to_string()),
                            );
                        } else {
                            stack.push(k);
                        }
                    }
                    continue;
                }
                _ => {}
            }
            let mut cc = n.walk();
            stack.extend(n.named_children(&mut cc));
        }
    }
    out
}

/// Mint a `handler_at_<line>` closure for an inline function at `node`,
/// unless a definition already starts there. Its qualified name hangs off
/// the innermost definition holding it.
pub(crate) fn mint_closure(facts: &mut FileFacts, node: Node, src: &[u8]) {
    let start = node.start_byte() as u32;
    let line = node.start_position().row as u32 + 1;
    let simple = format!("handler_at_{line}");
    if let Some(def) = facts.definitions.iter_mut().find(|d| d.start_byte == start) {
        // The general JS walker sees argument closures before the router
        // pass. Reuse that exact definition but keep the existing public
        // handler identity. Never rename a source-named function.
        if node.child_by_field_name("name").is_some()
            || def.simple_name
                != format!("closure_at_{line}_{}", node.start_position().column + 1)
        {
            return;
        }
        let prefix_len = def.qualified_name.len() - def.simple_name.len();
        let old = def.qualified_name.clone();
        def.qualified_name.replace_range(prefix_len.., &simple);
        let new = def.qualified_name.clone();
        def.simple_name = simple;
        def.attributes.push("synthetic".to_owned());
        let end = def.end_byte;
        for child in &mut facts.definitions {
            if start < child.start_byte
                && child.end_byte <= end
                && child
                    .qualified_name
                    .strip_prefix(&old)
                    .is_some_and(|s| s.starts_with('.'))
            {
                child.qualified_name.replace_range(..old.len(), &new);
            }
        }
        return;
    }
    let parent = facts
        .definitions
        .iter()
        .filter(|d| d.start_byte <= start && node.end_byte() as u32 <= d.end_byte)
        .min_by_key(|d| d.end_byte - d.start_byte);
    let qualified_name = match parent {
        Some(p) => format!("{}.{simple}", p.qualified_name),
        None => simple.clone(),
    };
    facts.definitions.push(DefRecord {
        simple_name: simple,
        qualified_name,
        variant: DefVariant::NamedClosure,
        start_line: line,
        end_line: node.end_position().row as u32 + 1,
        start_byte: start,
        end_byte: node.end_byte() as u32,
        signature_hint: crate::plugins::extract_signature(text(node, src)),
        visibility: String::new(),
        attributes: vec!["synthetic".to_string()],
        ..Default::default()
    });
}

struct Walker<'a> {
    src: &'a [u8],
    imports: HashMap<String, (String, String)>,
    out: Vec<ViewRef>,
    /// Inline resolvers to mint.
    closures: Vec<Node<'a>>,
    /// Router calls already read as part of an enclosing router.
    done: std::collections::HashSet<usize>,
}

impl<'a> Walker<'a> {
    fn push(&mut self, kind: &str, at: Node, owner: &str, path: &str, extra: String) {
        self.out.push(ViewRef {
            kind: kind.to_string(),
            name: path.to_string(),
            site_line: at.start_position().row as u32 + 1,
            site_byte: at.start_byte() as u32,
            detail: format!("owner={owner}\npath={path}{extra}"),
        });
    }

    fn mount(&mut self, at: Node, owner: &str, path: &str, name: &str) {
        let mut extra = format!("\nref={name}");
        if let Some((spec, orig)) = self.imports.get(name) {
            extra.push_str(&format!("\nimport={spec}\norig={orig}"));
        }
        self.push(MOUNT_KIND, at, owner, path, extra);
    }

    fn procedure(&mut self, call: Node<'a>, verb: &str, owner: &str, path: &str) {
        self.done.insert(call.start_byte());
        let Some(arg) = first_arg(call) else { return };
        let extra = if is_function(arg) {
            self.closures.push(arg);
            format!("\nverb={verb}\nfnbyte={}", arg.start_byte())
        } else if arg.kind() == "identifier" {
            format!("\nverb={verb}\nfn={}", text(arg, self.src))
        } else {
            return;
        };
        self.push(PROCEDURE_KIND, call, owner, path, extra);
    }

    /// A value under `path` of a router.
    fn value(&mut self, v: Node<'a>, owner: &str, path: &str, depth: u8) {
        if depth > 16 {
            return;
        }
        match v.kind() {
            "object" => self.object(v, owner, path, depth + 1),
            "identifier" => {
                let name = text(v, self.src).to_string();
                self.mount(v, owner, path, &name);
            }
            "parenthesized_expression" | "as_expression" | "satisfies_expression" => {
                if let Some(inner) = v.named_child(0) {
                    self.value(inner, owner, path, depth + 1);
                }
            }
            "call_expression" => {
                if is_router_call(v, self.src) {
                    self.done.insert(v.start_byte());
                    if let Some(a) = first_arg(v) {
                        self.value(a, owner, path, depth + 1);
                    }
                } else if is_merge_call(v, self.src) {
                    self.done.insert(v.start_byte());
                    for a in args(v) {
                        self.value(a, owner, path, depth + 1);
                    }
                } else if let Some(verb) = procedure_verb(v, self.src) {
                    self.procedure(v, verb, owner, path);
                }
            }
            _ => {}
        }
    }

    fn object(&mut self, obj: Node<'a>, owner: &str, prefix: &str, depth: u8) {
        let mut c = obj.walk();
        let kids: Vec<Node> = obj.named_children(&mut c).collect();
        for k in kids {
            match k.kind() {
                "pair" => {
                    let (Some(key), Some(val)) =
                        (k.child_by_field_name("key"), k.child_by_field_name("value"))
                    else {
                        continue;
                    };
                    if key.kind() == "computed_property_name" {
                        continue;
                    }
                    let path = join(prefix, &key_text(key, self.src));
                    self.value(val, owner, &path, depth);
                }
                "shorthand_property_identifier" => {
                    let name = text(k, self.src).to_string();
                    self.mount(k, owner, &join(prefix, &name), &name);
                }
                "spread_element" => {
                    if let Some(inner) = k.named_child(0) {
                        self.value(inner, owner, prefix, depth);
                    }
                }
                _ => {}
            }
        }
    }
}

/// The const a value is assigned to (`export const appRouter = …`).
fn assigned_name<'s>(n: Node, src: &'s [u8]) -> Option<&'s str> {
    let mut p = n.parent()?;
    while matches!(
        p.kind(),
        "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
            | "await_expression"
    ) {
        p = p.parent()?;
    }
    (p.kind() == "variable_declarator")
        .then(|| p.child_by_field_name("name"))
        .flatten()
        .filter(|n| n.kind() == "identifier")
        .map(|n| text(n, src))
}

/// Record the file's routers, procedures and client calls.
pub fn collect<'a>(tree: &'a tree_sitter::Tree, src: &'a [u8], facts: &mut FileFacts) {
    let root = tree.root_node();
    let mut w = Walker {
        src,
        imports: imports(root, src),
        out: Vec::new(),
        closures: Vec::new(),
        done: Default::default(),
    };
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "call_expression" && !w.done.contains(&node.start_byte()) {
            if is_router_call(node, src) || is_merge_call(node, src) {
                let owner = assigned_name(node, src).unwrap_or("").to_string();
                // Only a router written with an object (or merged names)
                // is one: `express.Router()` takes none.
                let has_router_arg = args(node)
                    .first()
                    .is_some_and(|a| matches!(a.kind(), "object" | "identifier"));
                if has_router_arg {
                    w.value(node, &owner, "", 0);
                }
            } else if let Some(verb) = procedure_verb(node, src)
                && chain_is_procedure(node, src)
                && let Some(owner) = assigned_name(node, src)
            {
                let owner = owner.to_string();
                w.procedure(node, verb, &owner, "");
            } else if let Some(r) = client_call(node, src) {
                w.out.push(r);
            }
        }
        let mut c = node.walk();
        let kids: Vec<Node> = node.named_children(&mut c).collect();
        stack.extend(kids.into_iter().rev());
    }
    let Walker { out, closures, .. } = w;
    for c in closures {
        mint_closure(facts, c, src);
    }
    facts.view_refs.extend(out);
}

/// `api.post.byId.useQuery(…)`: a client verb called through a receiver
/// path of plain names, at least a root object and one procedure name.
fn client_call(call: Node, src: &[u8]) -> Option<ViewRef> {
    let f = call.child_by_field_name("function")?;
    if f.kind() != "member_expression" {
        return None;
    }
    let verb = text(f.child_by_field_name("property")?, src);
    if !CLIENT_VERBS.contains(&verb) {
        return None;
    }
    let mut segs = Vec::new();
    let mut o = f.child_by_field_name("object")?;
    loop {
        match o.kind() {
            "member_expression" => {
                segs.push(text(o.child_by_field_name("property")?, src));
                o = o.child_by_field_name("object")?;
            }
            "identifier" | "this" => {
                segs.push(text(o, src));
                break;
            }
            _ => return None,
        }
    }
    segs.reverse();
    // A procedure builder (`t.procedure.query(fn)`) is the server side.
    if segs
        .iter()
        .any(|s| s.to_ascii_lowercase().contains("procedure"))
    {
        return None;
    }
    let path = segs.join(".");
    let names = segs.iter().filter(|s| **s != "this").count();
    (names >= 2).then(|| ViewRef {
        kind: CALL_KIND.into(),
        name: path,
        site_line: call.start_position().row as u32 + 1,
        site_byte: call.start_byte() as u32,
        detail: format!("protocol={PROTOCOL}\nspace={SPACE}\ncall={verb}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str) -> FileFacts {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        let mut f =
            FileFacts::new(cgg_core::ids::FileId::new(0), "a.ts".into(), "typescript");
        collect(&tree, src.as_bytes(), &mut f);
        f
    }

    #[test]
    fn routers_procedures_and_mounts() {
        let f = run(r#"import { other as renamed } from "./other";
export const appRouter = t.router({
  a: publicProcedure.input(z.string()).query(({ input }) => input),
  b: { c: t.procedure.mutation(handler) },
  nested: router({ d: p.subscription(async () => 1) }),
  sub: renamed,
  short,
  ...spread,
});
export const solo = authedProcedure.query(async () => 2);
"#);
        let got: Vec<(String, String)> = f
            .view_refs
            .iter()
            .map(|v| (v.kind.clone(), v.name.clone()))
            .collect();
        assert!(
            got.contains(&(PROCEDURE_KIND.into(), "a".into())),
            "{got:?}"
        );
        assert!(
            got.contains(&(PROCEDURE_KIND.into(), "b.c".into())),
            "{got:?}"
        );
        assert!(
            got.contains(&(PROCEDURE_KIND.into(), "nested.d".into())),
            "{got:?}"
        );
        assert!(got.contains(&(MOUNT_KIND.into(), "sub".into())), "{got:?}");
        assert!(
            got.contains(&(MOUNT_KIND.into(), "short".into())),
            "{got:?}"
        );
        assert!(got.contains(&(MOUNT_KIND.into(), "".into())), "{got:?}");
        assert!(got.contains(&(PROCEDURE_KIND.into(), "".into())), "{got:?}");
        let sub = f.view_refs.iter().find(|v| v.name == "sub").unwrap();
        assert!(
            sub.detail.contains("import=./other\norig=other"),
            "{}",
            sub.detail
        );
        // Three inline resolvers minted.
        assert_eq!(
            f.definitions
                .iter()
                .filter(|d| d.simple_name.starts_with("handler_at_"))
                .count(),
            3
        );
    }

    #[test]
    fn specifier_scores() {
        let from = "/r/routers/_app.ts";
        assert_eq!(
            spec_score(from, "./viewer/_router", "/r/routers/viewer/_router.ts"),
            usize::MAX
        );
        assert_eq!(
            spec_score(from, "./viewer/_router", "/r/x/viewer/_router.ts"),
            0
        );
        assert_eq!(
            spec_score(
                "/r/a/admin/_router.ts",
                "./toggle.procedure",
                "/r/a/admin/toggle.procedure.ts"
            ),
            usize::MAX
        );
        assert_eq!(
            spec_score("/r/a/b/c.ts", "../d", "/r/a/d/index.ts"),
            usize::MAX
        );
        assert_eq!(
            spec_score(
                from,
                "@/server/api/routers/post",
                "/r/src/server/api/routers/post.ts"
            ),
            4
        );
        assert_eq!(spec_score(from, "@trpc/server", "/r/a/router.ts"), 0);
    }

    #[test]
    fn client_calls() {
        let f = run(r#"function C() {
  api.post.byId.useQuery({ id: 1 });
  trpc.a.mutate();
  utils.post.invalidate();
  client.query("x");
  this.trpc.post.list.query();
}"#);
        let keys: Vec<&str> = f
            .view_refs
            .iter()
            .filter(|v| v.kind == CALL_KIND)
            .map(|v| v.name.as_str())
            .collect();
        assert_eq!(keys, vec!["api.post.byId", "trpc.a", "this.trpc.post.list"]);
    }
}
