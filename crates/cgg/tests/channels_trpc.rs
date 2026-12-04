//! tRPC client ↔ server links (`frameworks::trpc`, `frameworks::channels`):
//! a procedure is an entry routed by its path through the routers, and a
//! client call through the proxy (`api.post.byId.useQuery()`) reaches it.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// Every callable's qualified name, and every `channel` edge as
/// `(caller, callee, via family)` (callees of one name in several files
/// count once each).
fn run(files: &[(&str, &str)]) -> (BTreeSet<String>, Vec<(String, String, String)>) {
    let tmp = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = tmp.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = tmp.path().join("g.json");
    Command::cargo_bin("cgg")
        .unwrap()
        .args(["--jobs", "1", "-q", "-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| -> String {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let names = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| c["qualified_name"].as_str().unwrap().to_string())
        .collect();
    let edges = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["resolver"] == "channel")
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["via"]["family"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    (names, edges)
}

/// The handler a procedure's entry node points at, by route.
fn handler_of(files: &[(&str, &str)]) -> BTreeSet<(String, String)> {
    let tmp = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = tmp.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = tmp.path().join("g.json");
    Command::cargo_bin("cgg")
        .unwrap()
        .args(["--jobs", "1", "-q", "-t", "json", "-o"])
        .arg(&out)
        .arg(tmp.path())
        .assert()
        .success();
    let g: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out).unwrap()).unwrap();
    let qn = |id: &serde_json::Value| -> String {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| {
            let s = qn(&e["src"]);
            let route = s.strip_prefix("<framework-entry>::network::trpc::")?;
            Some((route.to_string(), qn(&e["dst"])))
        })
        .collect()
}

fn linked(e: &[(String, String, String)], from: &str, to: &str) -> bool {
    e.iter()
        .any(|(s, d, v)| s.ends_with(from) && d.ends_with(to) && v == "trpc")
}

const TRPC: &str = r#"import { initTRPC } from "@trpc/server";

const t = initTRPC.create();
export const createTRPCRouter = t.router;
export const mergeRouters = t.mergeRouters;
export const publicProcedure = t.procedure;
export const protectedProcedure = t.procedure.use(({ next }) => next());
"#;

const POST_ROUTER: &str = r#"import { z } from "zod";
import { createTRPCRouter, publicProcedure, protectedProcedure } from "../trpc";
import { byId } from "./procedures/byId";

function listPosts() {
  return [];
}

export const postRouter = createTRPCRouter({
  byId,
  list: publicProcedure.query(listPosts),
  create: protectedProcedure
    .input(z.object({ name: z.string() }))
    .mutation(async ({ input }) => {
      return save(input.name);
    }),
  comments: createTRPCRouter({
    add: protectedProcedure.mutation(() => addComment()),
  }),
  drafts: {
    latest: publicProcedure.query(() => latestDraft()),
  },
});
"#;

const BY_ID: &str = r#"import { publicProcedure } from "../../trpc";

export const byId = publicProcedure.input(String).query(({ input }) => findPost(input));
"#;

const ROOT: &str = r#"import { createTRPCRouter, mergeRouters } from "./trpc";
import { postRouter as posts } from "./routers/post";
import { userRouter } from "./routers/user";

export const appRouter = createTRPCRouter({
  post: posts,
  account: mergeRouters(userRouter),
});
"#;

const USER_ROUTER: &str = r#"import { createTRPCRouter, publicProcedure } from "../trpc";

export const userRouter = createTRPCRouter({
  me: publicProcedure.query(() => currentUser()),
});
"#;

fn server() -> Vec<(&'static str, &'static str)> {
    vec![
        ("src/server/trpc.ts", TRPC),
        ("src/server/routers/post.ts", POST_ROUTER),
        ("src/server/routers/procedures/byId.ts", BY_ID),
        ("src/server/routers/user.ts", USER_ROUTER),
        ("src/server/root.ts", ROOT),
    ]
}

#[test]
fn procedures_are_entries_routed_by_their_path() {
    let routes = handler_of(&server());
    let route_names: BTreeSet<&str> = routes.iter().map(|(r, _)| r.as_str()).collect();
    for want in [
        "post.byId",
        "post.list",
        "post.create",
        "post.comments.add",
        "post.drafts.latest",
        "account.me",
    ] {
        assert!(route_names.contains(want), "{want}: {routes:#?}");
    }
    // A named resolver is the function itself; inline ones are minted.
    assert!(
        routes.contains(&("post.list".to_string(), "listPosts".to_string())),
        "{routes:#?}"
    );
    assert!(
        routes
            .iter()
            .any(|(r, h)| r == "post.create" && h.contains("handler_at_")),
        "{routes:#?}"
    );
    // A router is mounted under its path only, never at the root.
    assert!(!route_names.contains("list"), "{routes:#?}");
}

#[test]
fn react_and_vanilla_clients_reach_procedures_through_nested_routers() {
    let mut files = server();
    files.push((
        "src/app/page.tsx",
        r#"import { api } from "../trpc/react";

export function Posts() {
  const post = api.post.byId.useQuery("1");
  const list = api.post.list.useSuspenseQuery();
  const create = api.post.create.useMutation();
  const add = api.post.comments.add.useMutation();
  const draft = api.post.drafts.latest.useQuery();
  const utils = api.useUtils();
  utils.post.list.invalidate();
  return null;
}
"#,
    ));
    files.push((
        "web/client.js",
        r#"import { createTRPCClient } from "@trpc/client";

const trpc = createTRPCClient({ links: [] });

export async function me() {
  return trpc.account.me.query();
}

export async function nothing() {
  return trpc.post.missing.query();
}
"#,
    ));
    let (_, e) = run(&files);
    assert!(
        linked(&e, "Posts", "findPost") || linked(&e, "Posts", "handler_at_3"),
        "{e:#?}"
    );
    assert!(linked(&e, "Posts", "listPosts"), "{e:#?}");
    assert!(
        e.iter()
            .filter(|(s, _, v)| s == "Posts" && v == "trpc")
            .count()
            == 5,
        "{e:#?}"
    );
    // JavaScript vanilla client to a merged router.
    assert!(
        e.iter().any(|(s, _, v)| s.ends_with("me") && v == "trpc"),
        "{e:#?}"
    );
    // A path no procedure serves links nothing.
    assert!(!e.iter().any(|(s, _, _)| s.ends_with("nothing")), "{e:#?}");
}

#[test]
fn a_client_with_no_server_in_the_tree_links_nothing() {
    let (_, e) = run(&[(
        "app/page.tsx",
        r#"import { api } from "~/trpc/react";

export function Page() {
  return api.post.byId.useQuery("1");
}
"#,
    )]);
    assert!(e.is_empty(), "{e:#?}");
}

#[test]
fn a_mounted_name_follows_the_import_not_another_router_of_that_name() {
    let (_, e) = run(&[
        ("server/trpc.ts", TRPC),
        (
            "server/a/router.ts",
            r#"import { createTRPCRouter, publicProcedure } from "../trpc";
export const itemsRouter = createTRPCRouter({
  get: publicProcedure.query(() => fromA()),
});
"#,
        ),
        (
            "server/b/router.ts",
            r#"import { createTRPCRouter, publicProcedure } from "../trpc";
export const itemsRouter = createTRPCRouter({
  get: publicProcedure.query(() => fromB()),
});
"#,
        ),
        (
            "server/root.ts",
            r#"import { createTRPCRouter } from "./trpc";
import { itemsRouter } from "./b/router";
export const appRouter = createTRPCRouter({ items: itemsRouter });
"#,
        ),
        (
            "client/use.ts",
            r#"import { trpc } from "./trpc";
export function useItems() {
  return trpc.items.get.useQuery();
}
"#,
        ),
    ]);
    let hits: Vec<_> = e.iter().filter(|(s, _, _)| s == "useItems").collect();
    assert_eq!(hits.len(), 1, "{e:#?}");
    // The handler is the closure in b/router.ts (line 3), the only file
    // whose router the root mounts.
    assert!(hits[0].1.ends_with("handler_at_3"), "{e:#?}");
}

#[test]
fn an_ambiguous_path_links_every_server_up_to_the_cap() {
    // Two separate apps in one tree, both serving `ping`.
    let app = |n: &str| {
        format!(
            r#"import {{ initTRPC }} from "@trpc/server";
const t = initTRPC.create();
export const appRouter{n} = t.router({{
  ping: t.procedure.query(() => pong{n}()),
}});
"#
        )
    };
    let a = app("A");
    let b = app("B");
    let (_, e) = run(&[
        ("a/server.ts", &a),
        ("b/server.ts", &b),
        (
            "c/client.ts",
            r#"import { createTRPCProxyClient } from "@trpc/client";
const client = createTRPCProxyClient({ links: [] });
export async function ping() {
  return client.ping.query();
}
"#,
        ),
    ]);
    assert_eq!(
        e.iter().filter(|(s, _, _)| s == "ping").count(),
        2,
        "{e:#?}"
    );
    // Past the cap a key links nothing.
    let many: Vec<(String, String)> = (0..6)
        .map(|i| (format!("s{i}/server.ts"), app(&i.to_string())))
        .collect();
    let mut files: Vec<(&str, &str)> =
        many.iter().map(|(p, b)| (p.as_str(), b.as_str())).collect();
    files.push((
        "c/client.ts",
        r#"import { createTRPCProxyClient } from "@trpc/client";
const client = createTRPCProxyClient({ links: [] });
export async function ping() {
  return client.ping.query();
}
"#,
    ));
    let (_, e) = run(&files);
    assert!(e.is_empty(), "{e:#?}");
}
