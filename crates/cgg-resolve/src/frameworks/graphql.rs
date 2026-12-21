//! GraphQL resolvers as entries routed by their field coordinate
//! (`Query.users`), the key the channel linker joins client operation
//! documents (`cgg_lang::graphql_ops`) to.
//!
//! [`entries`] makes the entries no generic matcher can: JS/TS resolver
//! maps (`graphql-resolvers`, from `graphql-resolver` records), gqlgen
//! resolver methods (`queryResolver.Users` → `Query.users`) and the
//! public methods of Hot Chocolate operation types (`GetBooks` →
//! `Query.books`). [`key_routes`] rewrites the routes of the rule-made
//! entries of `rules::GRAPHQL_SERVER_RULES` to coordinates:
//!
//! * by attribute: `@DgsQuery(field = "x")`, `@DgsData(parentType, field)`,
//!   `@QueryMapping("x")`, `@SchemaMapping(typeName, field)`,
//!   `@strawberry.mutation(name = "x")`, type-graphql/NestJS
//!   `@Query(() => T, { name: "x" })`;
//! * by the declaring type's name (`QueryType`, `AccountQueries`,
//!   `QueryRoot`, `MutationType` …): graphene `resolve_<field>`, strawberry
//!   fields, graphql-ruby members, async-graphql/juniper `#[Object]`
//!   methods;
//! * by the field that mounts a mutation or resolver class: graphene
//!   `create_user = CreateUser.Field()`, graphql-ruby
//!   `field :create_post, mutation: Mutations::CreatePost` (the class's
//!   `mutate` / `resolve`).
//!
//! An entry whose coordinate cannot be read keeps its route.

use std::collections::{BTreeMap, BTreeSet};

use cgg_core::FileFacts;
use cgg_core::frameworks::rules::GRAPHQL_SERVER_RULES;
use cgg_core::frameworks::{EntryShape, FrameworkEntry, TrustKind};
use cgg_core::graph::{CallableNode, Graph};
use cgg_core::ids::{CallableId, FileId};
use cgg_lang::angularjs::field;
use cgg_lang::graphql_ops::{FIELD_TYPE_KIND, RESOLVER_KIND, ROOT_TYPE_KIND};

/// `user_list` → `userList`.
fn camel(s: &str) -> String {
    let mut out = String::new();
    let mut up = false;
    for (i, c) in s.chars().enumerate() {
        if c == '_' && i > 0 {
            up = true;
        } else if up {
            out.extend(c.to_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().chain(c).collect(),
        None => String::new(),
    }
}

/// The root operation type a type's name says it extends: `QueryType`,
/// `QueryRoot`, `AccountQueries`, `queryResolver`, `BookMutation` …
pub(crate) fn op_of_owner(owner: &str) -> Option<&'static str> {
    let last = owner
        .rsplit(['.', ':', '#', '\\'])
        .next()
        .unwrap_or(owner)
        .to_ascii_lowercase();
    let mut base = last.as_str();
    for suffix in ["resolvers", "resolver", "type", "root", "object", "fields"] {
        if let Some(b) = base.strip_suffix(suffix)
            && !b.is_empty()
        {
            base = b;
            break;
        }
    }
    for (ends, op) in [
        ("queries", "Query"),
        ("query", "Query"),
        ("mutations", "Mutation"),
        ("mutation", "Mutation"),
        ("subscriptions", "Subscription"),
        ("subscription", "Subscription"),
    ] {
        if base.ends_with(ends) {
            return Some(op);
        }
    }
    None
}

/// The callable's owner type, last segment (`Types::QueryType::all_posts`
/// → `QueryType`).
fn owner_of(c: &CallableNode) -> &str {
    let qn = c.qualified_name.as_str();
    let head = qn
        .strip_suffix(c.simple_name.as_str())
        .unwrap_or(qn)
        .trim_end_matches(['.', ':', '#']);
    head.rsplit(['.', ':', '#']).next().unwrap_or("")
}

/// A `key = "value"` (or `key: "value"`) argument in an attribute's text.
fn named_arg(attr: &str, key: &str) -> Option<String> {
    let mut from = 0;
    while let Some(i) = attr[from..].find(key).map(|i| i + from) {
        from = i + key.len();
        if attr[..i]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        let rest = attr[from..].trim_start();
        let Some(rest) = rest.strip_prefix(['=', ':']) else {
            continue;
        };
        let rest = rest.trim_start();
        let q = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let body = &rest[1..];
        let end = body.find(q)?;
        return Some(body[..end].to_string()).filter(|s| !s.is_empty());
    }
    None
}

/// The first bare string argument of an attribute (`@QueryMapping("x")`).
fn first_string(attr: &str) -> Option<String> {
    let open = attr.find('(')?;
    let rest = attr[open + 1..].trim_start();
    let q = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let body = &rest[1..];
    let end = body.find(q)?;
    Some(body[..end].to_string()).filter(|s| !s.is_empty())
}

/// The attribute's name without `@`/`#[`/arguments.
fn attr_name(a: &str) -> &str {
    let a = a.trim().trim_start_matches('@').trim_start_matches("#[");
    let a = a.split(['(', ']']).next().unwrap_or(a).trim();
    a.rsplit('.').next().unwrap_or(a)
}

/// The coordinates an entry of a GraphQL rule serves, or nothing.
fn coordinates(
    framework: &str,
    c: &CallableNode,
    mounts: &BTreeMap<&str, Vec<(String, String)>>,
) -> Vec<String> {
    let method = c.simple_name.as_str();
    let owner = owner_of(c);
    for a in &c.attributes {
        let name = attr_name(a);
        let op = match name {
            "DgsQuery" | "QueryMapping" | "Query" => Some("Query"),
            "DgsMutation" | "MutationMapping" | "Mutation" => Some("Mutation"),
            "DgsSubscription" | "SubscriptionMapping" | "Subscription" => {
                Some("Subscription")
            }
            "mutation" if framework == "strawberry" => Some("Mutation"),
            "subscription" if framework == "strawberry" => Some("Subscription"),
            _ => None,
        };
        if let Some(op) = op {
            let f = named_arg(a, "field")
                .or_else(|| named_arg(a, "name"))
                .or_else(|| {
                    (name.ends_with("Mapping"))
                        .then(|| first_string(a))
                        .flatten()
                })
                .unwrap_or_else(|| camel(method));
            return vec![format!("{op}.{f}")];
        }
        if matches!(name, "DgsData" | "SchemaMapping") {
            let ty = named_arg(a, "parentType").or_else(|| named_arg(a, "typeName"));
            let f = named_arg(a, "field").unwrap_or_else(|| method.to_string());
            if let Some(ty) = ty {
                return vec![format!("{ty}.{f}")];
            }
        }
        if framework == "strawberry" && name == "field" {
            if let Some(op) = op_of_owner(owner) {
                let f = named_arg(a, "name").unwrap_or_else(|| camel(method));
                return vec![format!("{op}.{f}")];
            }
            return Vec::new();
        }
    }
    match framework {
        "graphene" => {
            if let Some(f) = method.strip_prefix("resolve_")
                && let Some(op) = op_of_owner(owner)
            {
                return vec![format!("{op}.{}", camel(f))];
            }
            if let Some(f) = method.strip_prefix("subscribe_") {
                return vec![format!("Subscription.{}", camel(f))];
            }
            if matches!(
                method,
                "mutate"
                    | "mutate_and_get_payload"
                    | "perform_mutate"
                    | "perform_mutation"
            ) {
                return mounted(owner, mounts);
            }
            Vec::new()
        }
        "graphql-ruby" => {
            if matches!(method, "resolve" | "subscribe") {
                let m = mounted(owner, mounts);
                if !m.is_empty() {
                    return m;
                }
            }
            match op_of_owner(owner) {
                Some(op) => vec![format!("{op}.{}", camel(method))],
                None => Vec::new(),
            }
        }
        "async-graphql" | "juniper" => match op_of_owner(owner) {
            Some(op) => vec![format!("{op}.{}", camel(method))],
            None => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// The root fields a mutation or resolver class serves: the
/// `graphql-field-type` records naming it from an operation type.
fn mounted(owner: &str, mounts: &BTreeMap<&str, Vec<(String, String)>>) -> Vec<String> {
    mounts
        .get(owner)
        .into_iter()
        .flatten()
        .filter_map(|(cls, f)| op_of_owner(cls).map(|op| format!("{op}.{}", camel(f))))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Rewrite the routes of GraphQL rule entries to field coordinates.
pub fn key_routes(entries: &mut Vec<FrameworkEntry>, graph: &Graph, facts: &[FileFacts]) {
    if !entries
        .iter()
        .any(|e| GRAPHQL_SERVER_RULES.contains(&e.framework.as_str()))
    {
        return;
    }
    // Class last segment → (declaring type, field) of each field mounting it.
    let mut mounts: BTreeMap<&str, Vec<(String, String)>> = BTreeMap::new();
    for f in facts {
        for v in f.view_refs.iter().filter(|v| v.kind == FIELD_TYPE_KIND) {
            let Some(ty) = field(&v.detail, "type") else {
                continue;
            };
            let ty = ty.rsplit(['.', ':']).next().unwrap_or(ty);
            if let Some((cls, f)) = v.name.split_once('.') {
                mounts
                    .entry(ty)
                    .or_default()
                    .push((cls.to_string(), f.to_string()));
            }
        }
    }
    let mut extra = Vec::new();
    for e in entries.iter_mut() {
        if !GRAPHQL_SERVER_RULES.contains(&e.framework.as_str()) || e.route.contains('.')
        {
            continue;
        }
        let Some(c) = graph.callables.get(&e.target) else {
            continue;
        };
        let mut keys = coordinates(&e.framework, c, &mounts).into_iter();
        if let Some(first) = keys.next() {
            e.route = first;
            for k in keys {
                let mut more = e.clone();
                more.route = k;
                extra.push(more);
            }
        }
    }
    entries.extend(extra);
}

fn entry(
    framework: &str,
    c: &CallableNode,
    route: String,
    evidence: String,
    shape: EntryShape,
    line: u32,
) -> FrameworkEntry {
    FrameworkEntry {
        framework: framework.to_string(),
        kind: TrustKind::Network,
        shape,
        route,
        target: c.id,
        target_name: c.qualified_name.clone(),
        evidence,
        file: c.file,
        site_line: line,
        node: true,
    }
}

/// gqlgen's field for a resolver method: `Users` → `users`.
fn gqlgen_coordinate(owner: &str, method: &str) -> Option<String> {
    let ty = owner.strip_suffix("Resolver")?;
    if !owner.starts_with(|c: char| c.is_ascii_lowercase())
        || !method.starts_with(|c: char| c.is_ascii_uppercase())
        || ty.is_empty()
    {
        return None;
    }
    let mut t = ty.chars();
    let ty: String = t.next()?.to_uppercase().chain(t).collect();
    Some(format!("{ty}.{}", lower_first(method)))
}

/// Hot Chocolate's field for a method: `GetBooksAsync` → `books`.
fn hotchocolate_field(method: &str) -> String {
    let m = method.strip_suffix("Async").unwrap_or(method);
    let m = match m.strip_prefix("Get") {
        Some(r) if r.starts_with(|c: char| c.is_ascii_uppercase()) => r,
        _ => m,
    };
    lower_first(m)
}

/// The entries of resolver maps, gqlgen resolvers and Hot Chocolate types.
pub fn entries(
    graph: &Graph,
    facts: &[FileFacts],
    active: &dyn Fn(&str, &str) -> bool,
) -> Vec<FrameworkEntry> {
    let mut out = Vec::new();
    let gqlgen = active("gqlgen", "go");
    let hc = active("hotchocolate", "csharp");
    let resolver_files: BTreeSet<FileId> = facts
        .iter()
        .filter(|f| {
            active("graphql-resolvers", &f.language)
                && f.view_refs.iter().any(|v| v.kind == RESOLVER_KIND)
        })
        .map(|f| f.file)
        .collect();
    // Hot Chocolate operation types by class name.
    let mut hc_types: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    if hc {
        for f in facts.iter().filter(|f| f.language == "csharp") {
            for v in f.view_refs.iter().filter(|v| v.kind == ROOT_TYPE_KIND) {
                if let Some(op) = field(&v.detail, "op") {
                    hc_types.entry(v.name.as_str()).or_default().insert(op);
                }
            }
        }
    }
    if resolver_files.is_empty() && !gqlgen && hc_types.is_empty() {
        return out;
    }
    let mut at: BTreeMap<(FileId, u32), CallableId> = BTreeMap::new();
    let mut named: BTreeMap<(FileId, &str), CallableId> = BTreeMap::new();
    let mut js_by_name: BTreeMap<&str, Vec<CallableId>> = BTreeMap::new();
    for c in graph.callables.values() {
        if c.qualified_name.starts_with('<') {
            continue;
        }
        if resolver_files.contains(&c.file) {
            at.insert((c.file, c.start_byte), c.id);
            named
                .entry((c.file, c.simple_name.as_str()))
                .or_insert(c.id);
        }
        if matches!(c.language.as_str(), "javascript" | "typescript") {
            js_by_name
                .entry(c.simple_name.as_str())
                .or_default()
                .push(c.id);
        }
        if gqlgen
            && c.language == "go"
            && let Some(route) = gqlgen_coordinate(owner_of(c), &c.simple_name)
        {
            out.push(entry(
                "gqlgen",
                c,
                route,
                format!("declares `{}`", owner_of(c)),
                EntryShape::BaseType,
                c.start_line,
            ));
        }
        if c.language == "csharp"
            && let Some(ops) = hc_types.get(owner_of(c))
            && c.simple_name != owner_of(c)
            // The C# plugin records no visibility for most members.
            && !["private", "protected", "internal"]
                .iter()
                .any(|v| c.visibility.contains(v))
        {
            for op in ops {
                out.push(entry(
                    "hotchocolate",
                    c,
                    format!("{op}.{}", hotchocolate_field(&c.simple_name)),
                    format!("declares `{op}Type`"),
                    EntryShape::BaseType,
                    c.start_line,
                ));
            }
        }
    }
    let path_of = |file: FileId| {
        graph
            .files
            .get(&file)
            .map(|f| f.path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default()
    };
    for f in facts.iter().filter(|f| resolver_files.contains(&f.file)) {
        for v in f.view_refs.iter().filter(|v| v.kind == RESOLVER_KIND) {
            let target = if let Some(b) =
                field(&v.detail, "fnbyte").and_then(|b| b.parse().ok())
            {
                at.get(&(f.file, b)).copied()
            } else if let Some(n) = field(&v.detail, "fn") {
                named.get(&(f.file, n)).copied().or_else(|| {
                    // An imported resolver: the nearest declaring file.
                    let cands = js_by_name.get(n)?;
                    let here = path_of(f.file);
                    let score = |id: &CallableId| {
                        graph.callables.get(id).map_or(0, |c| {
                            crate::frameworks::trpc::shared_dirs(&here, &path_of(c.file))
                        })
                    };
                    let best = cands.iter().map(score).max()?;
                    let near: Vec<&CallableId> =
                        cands.iter().filter(|c| score(c) == best).collect();
                    (near.len() == 1).then(|| *near[0])
                })
            } else {
                None
            };
            let Some(c) = target.and_then(|t| graph.callables.get(&t)) else {
                continue;
            };
            let shape = if crate::frameworks::channels::is_minted_closure(c) {
                EntryShape::Closure
            } else {
                EntryShape::Registrar
            };
            out.push(entry(
                "graphql-resolvers",
                c,
                v.name.clone(),
                format!("registered by `{}`", v.name),
                shape,
                v.site_line,
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owners_and_names() {
        assert_eq!(op_of_owner("QueryType"), Some("Query"));
        assert_eq!(op_of_owner("Types::MutationType"), Some("Mutation"));
        assert_eq!(op_of_owner("AccountQueries"), Some("Query"));
        assert_eq!(op_of_owner("QueryRoot"), Some("Query"));
        assert_eq!(op_of_owner("queryResolver"), Some("Query"));
        assert_eq!(op_of_owner("SubscriptionRoot"), Some("Subscription"));
        assert_eq!(op_of_owner("UserType"), None);
        assert_eq!(op_of_owner("Query"), Some("Query"));
        assert_eq!(camel("user_list"), "userList");
        assert_eq!(
            gqlgen_coordinate("queryResolver", "Users").as_deref(),
            Some("Query.users")
        );
        assert_eq!(
            gqlgen_coordinate("todoResolver", "User").as_deref(),
            Some("Todo.user")
        );
        assert_eq!(gqlgen_coordinate("Resolver", "Query"), None);
        assert_eq!(hotchocolate_field("GetBooksAsync"), "books");
        assert_eq!(hotchocolate_field("Getaway"), "getaway");
        assert_eq!(
            named_arg("@DgsData(parentType = \"Query\", field = \"x\")", "field")
                .as_deref(),
            Some("x")
        );
        assert_eq!(
            named_arg("@Mutation(() => String, { name: \"addRecipe\" })", "name")
                .as_deref(),
            Some("addRecipe")
        );
        assert_eq!(
            first_string("@QueryMapping(\"books\")").as_deref(),
            Some("books")
        );
        assert_eq!(attr_name("@strawberry.mutation"), "mutation");
        assert_eq!(attr_name("@DgsData.List(x)"), "List");
    }
}
