//! GraphQL client ↔ server links (`frameworks::graphql`,
//! `frameworks::channels`): a resolver is an entry routed by its field
//! coordinate (`Query.users`), and an operation document's root fields
//! reach the resolvers serving them, across languages and libraries.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

struct Run {
    /// `(route, handler)` of every GraphQL entry.
    routes: BTreeSet<(String, String)>,
    /// `(caller, callee)` of every `channel` edge of protocol `graphql`,
    /// one per edge (same-named callees of several files each count).
    edges: Vec<(String, String)>,
}

const RULES: &[&str] = &[
    "graphql-resolvers",
    "type-graphql",
    "nestjs-graphql",
    "dgs",
    "spring-graphql",
    "strawberry",
    "graphene",
    "graphql-ruby",
    "async-graphql",
    "juniper",
    "gqlgen",
    "hotchocolate",
];

fn run(files: &[(&str, &str)]) -> Run {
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
    let mut routes = BTreeSet::new();
    let mut edges = Vec::new();
    for e in g["edges"].as_array().unwrap() {
        let (s, d) = (qn(&e["src"]), qn(&e["dst"]));
        if e["resolver"] == "channel" && e["via"]["family"] == "graphql" {
            edges.push((s, d));
        } else if let Some(rest) = s.strip_prefix("<framework-entry>::network::")
            && let Some((rule, route)) = rest.split_once("::")
            && RULES.contains(&rule)
        {
            routes.insert((route.to_string(), d));
        }
    }
    Run { routes, edges }
}

impl Run {
    fn route(&self, route: &str, handler: &str) -> bool {
        self.routes
            .iter()
            .any(|(r, h)| r == route && h.ends_with(handler))
    }
    fn linked(&self, from: &str, to: &str) -> bool {
        self.edges
            .iter()
            .any(|(s, d)| s.ends_with(from) && d.ends_with(to))
    }
    fn from(&self, from: &str) -> usize {
        self.edges.iter().filter(|(s, _)| s.ends_with(from)).count()
    }
}

const TS_RESOLVERS: &str = r#"import { createSchema, createYoga } from "graphql-yoga";

function listAuthors() {
  return [];
}

export const resolvers = {
  Query: {
    books: () => [],
    authors: listAuthors,
    async book(_parent: unknown, args: { id: string }) {
      return args.id;
    },
  },
  Mutation: {
    addBook: async (_: unknown, { title }: { title: string }) => title,
  },
  Subscription: {
    bookAdded: { subscribe: () => null },
  },
  Book: {
    author: (b: { a: string }) => b.a,
  },
};

export const yoga = createYoga({ schema: createSchema({ typeDefs: "", resolvers }) });
"#;

const PY_SERVER: &str = r#"import graphene
import strawberry


class AccountQueries(graphene.ObjectType):
    user_list = graphene.List(graphene.String)

    def resolve_user_list(root, info):
        return []


class CreateUser(graphene.Mutation):
    ok = graphene.Boolean()

    def mutate(root, info, name):
        return CreateUser(ok=True)


class Mutation(graphene.ObjectType):
    create_user = CreateUser.Field()


@strawberry.type
class ShelfQuery:
    @strawberry.field(name="topShelf")
    def best_shelf(self) -> str:
        return ""
"#;

#[test]
fn resolvers_are_entries_routed_by_field_coordinate_in_every_server_language() {
    let r = run(&[
        ("ts/resolvers.ts", TS_RESOLVERS),
        (
            "ts/recipe.ts",
            r#"import { Resolver, Query, Mutation } from "type-graphql";

@Resolver()
export class RecipeResolver {
  @Query(() => String)
  recipe() {
    return "r";
  }

  @Mutation(() => String, { name: "addRecipe" })
  createRecipe() {
    return "t";
  }
}
"#,
        ),
        ("py/schema.py", PY_SERVER),
        (
            "rb/types.rb",
            r#"module Types
  class QueryType < GraphQL::Schema::Object
    field :all_posts, [String], null: false

    def all_posts
      []
    end
  end

  class MutationType < GraphQL::Schema::Object
    field :create_post, mutation: Mutations::CreatePost
  end
end

module Mutations
  class CreatePost < GraphQL::Schema::Mutation
    def resolve(title:)
      title
    end
  end
end
"#,
        ),
        (
            "go/schema.resolvers.go",
            r#"package graph

import (
	"context"

	"github.com/99designs/gqlgen/graphql"
)

var _ graphql.Marshaler

type queryResolver struct{}
type mutationResolver struct{}

func (r *queryResolver) Todos(ctx context.Context) ([]string, error) { return nil, nil }

func (r *mutationResolver) CreateTodo(ctx context.Context, text string) (string, error) {
	return text, nil
}
"#,
        ),
        (
            "java/Shows.java",
            r#"package app;

import com.netflix.graphql.dgs.DgsComponent;
import com.netflix.graphql.dgs.DgsQuery;
import com.netflix.graphql.dgs.DgsData;
import org.springframework.graphql.data.method.annotation.QueryMapping;
import org.springframework.graphql.data.method.annotation.SchemaMapping;

@DgsComponent
public class Shows {
    @DgsQuery
    public String shows() { return ""; }

    @DgsData(parentType = "Query", field = "showById")
    public String show(String id) { return id; }

    @QueryMapping("bookById")
    public String book(String id) { return id; }

    @SchemaMapping(typeName = "Mutation", field = "addShow")
    public String add(String t) { return t; }
}
"#,
        ),
        (
            "cs/Query.cs",
            r#"using HotChocolate;
using HotChocolate.Types;

public class Query
{
    public string GetBook() => "x";
}

[ExtendObjectType(OperationTypeNames.Mutation)]
public class BookMutations
{
    public string AddBookAsync(string title) => title;
}

public static class Setup
{
    public static void Configure(IServiceCollection s)
    {
        s.AddGraphQLServer().AddQueryType<Query>();
    }
}
"#,
        ),
        (
            "rs/schema.rs",
            r#"use async_graphql::Object;

pub struct QueryRoot;

#[Object]
impl QueryRoot {
    async fn hero_list(&self) -> Vec<String> {
        vec![]
    }
}
"#,
        ),
    ]);
    for (route, handler) in [
        ("Query.books", "resolvers.Query.books"),
        ("Query.authors", "listAuthors"),
        ("Query.book", "resolvers.Query.book"),
        ("Mutation.addBook", "resolvers.Mutation.addBook"),
        (
            "Subscription.bookAdded",
            "resolvers.Subscription.bookAdded.subscribe",
        ),
        ("Query.recipe", "recipe"),
        ("Mutation.addRecipe", "createRecipe"),
        ("Query.userList", "resolve_user_list"),
        ("Mutation.createUser", "CreateUser.mutate"),
        ("Query.topShelf", "best_shelf"),
        ("Query.allPosts", "all_posts"),
        ("Mutation.createPost", "CreatePost::resolve"),
        ("Query.todos", "queryResolver.Todos"),
        ("Mutation.createTodo", "mutationResolver.CreateTodo"),
        ("Query.shows", "Shows.shows"),
        ("Query.showById", "Shows.show"),
        ("Query.bookById", "Shows.book"),
        ("Mutation.addShow", "Shows.add"),
        ("Query.book", "Query.GetBook"),
        ("Mutation.addBook", "BookMutations.AddBookAsync"),
        ("Query.heroList", "QueryRoot::hero_list"),
    ] {
        assert!(
            r.route(route, handler),
            "{route} -> {handler}: {:#?}",
            r.routes
        );
    }
    // A resolver of another object type is not a root field.
    assert!(
        !r.routes.iter().any(|(rt, _)| rt.ends_with(".author")),
        "{:#?}",
        r.routes
    );
}

#[test]
fn operation_documents_reach_resolvers_across_languages() {
    let r = run(&[
        ("server/resolvers.ts", TS_RESOLVERS),
        ("server/schema.py", PY_SERVER),
        (
            "web/queries.ts",
            r#"import { gql } from "@apollo/client";

export const GET_USERS = gql`
  query GetUsers {
    userList
    ...Shelf
  }
  fragment Shelf on Query { topShelf }
`;
"#,
        ),
        (
            "web/Books.tsx",
            r#"import { gql, useQuery, useMutation, useApolloClient } from "@apollo/client";
import { GET_USERS } from "./queries";

const GET_BOOKS = gql`
  query GetBooks {
    books
    first: book(id: "1")
    ... on Query { authors }
  }
`;

export function Books() {
  const { data } = useQuery(GET_BOOKS);
  const [add] = useMutation(gql`
    mutation AddBook($t: String!) {
      addBook(title: $t)
    }
  `);
  return data;
}

export function Users() {
  return useQuery(GET_USERS);
}

export function CacheOnly() {
  const client = useApolloClient();
  client.writeQuery({ query: GET_BOOKS, data: {} });
}

export function Nothing() {
  return useQuery(gql`query { notServedAnywhere }`);
}
"#,
        ),
        (
            "py/client.py",
            r#"from gql import Client, gql

CREATE = """
mutation {
  createUser(name: "x") { ok }
}
"""


def run(client: Client):
    client.execute(gql("query { books }"))
    client.execute(gql(CREATE))
"#,
        ),
    ]);
    assert!(r.linked("Books", "resolvers.Query.books"), "{:#?}", r.edges); // books
    assert!(r.linked("Books", "resolvers.Query.book"), "{:#?}", r.edges);
    assert!(r.linked("Books", "listAuthors"), "{:#?}", r.edges);
    assert!(
        r.linked("Books", "resolvers.Mutation.addBook"),
        "{:#?}",
        r.edges
    ); // addBook
    // A document imported from another file, through a root fragment.
    assert!(r.linked("Users", "resolve_user_list"), "{:#?}", r.edges);
    assert!(r.linked("Users", "best_shelf"), "{:#?}", r.edges);
    // Python client to a TypeScript server and a Python server.
    assert!(
        r.linked("client.run", "resolvers.Query.books"),
        "{:#?}",
        r.edges
    );
    assert!(
        r.linked("client.run", "CreateUser.mutate"),
        "{:#?}",
        r.edges
    );
    // A cache write never reaches the server; a field nothing serves
    // links nothing.
    assert_eq!(r.from("CacheOnly"), 0, "{:#?}", r.edges);
    assert_eq!(r.from("Nothing"), 0, "{:#?}", r.edges);
}

#[test]
fn generated_operation_names_reach_graphql_file_operations() {
    let r = run(&[
        (
            "server/types.rb",
            r#"module Types
  class QueryType < GraphQL::Schema::Object
    field :all_posts, [String], null: false

    def all_posts
      []
    end
  end
end
"#,
        ),
        (
            "server/schema.rs",
            r#"use async_graphql::Object;

pub struct MutationRoot;

#[Object]
impl MutationRoot {
    async fn create_hero(&self, name: String) -> String {
        name
    }
}
"#,
        ),
        (
            "client/ops.graphql",
            r#"query allPosts {
  allPosts
}

mutation CreateHero($n: String!) {
  createHero(name: $n)
}
"#,
        ),
        (
            "android/Main.kt",
            r#"package app

import com.apollographql.apollo.ApolloClient

suspend fun load(client: ApolloClient) {
    client.query(AllPostsQuery()).execute()
    client.mutation(CreateHeroMutation(n = "x")).execute()
}
"#,
        ),
        (
            "ios/Load.swift",
            r#"import Apollo

func load(client: ApolloClient) {
    client.fetch(query: AllPostsQuery())
}
"#,
        ),
        (
            "web/Posts.tsx",
            r#"import { useAllPostsQuery, AllPostsDocument } from "./generated/graphql";
import { useQuery } from "@apollo/client";

export function Posts() {
  return useAllPostsQuery();
}

export function Raw() {
  return useQuery(AllPostsDocument);
}
"#,
        ),
    ]);
    assert!(r.linked("app.load", "all_posts"), "{:#?}", r.edges);
    assert!(r.linked("app.load", "create_hero"), "{:#?}", r.edges);
    assert!(
        r.edges.iter().any(|(s, d)| s.ends_with("load")
            && !s.starts_with("app.")
            && d.ends_with("all_posts")),
        "{:#?}",
        r.edges
    );
    assert!(r.linked("Posts", "all_posts"), "{:#?}", r.edges);
    assert!(r.linked("Raw", "all_posts"), "{:#?}", r.edges);
}

#[test]
fn an_ambiguous_field_links_every_resolver_up_to_the_cap() {
    // One resolver per file (and per copy of the same class name).
    let server = |_n: usize| {
        String::from(
            r#"import graphene


class PingQueries(graphene.ObjectType):
    ping = graphene.String()

    def resolve_ping(root, info):
        return "pong"
"#,
        )
    };
    let client = r#"from gql import gql


def ping(client):
    client.execute(gql("{ ping }"))
"#;
    let two: Vec<(String, String)> = (0..2)
        .map(|i| (format!("s{i}/schema.py"), server(i)))
        .collect();
    let mut files: Vec<(&str, &str)> =
        two.iter().map(|(p, b)| (p.as_str(), b.as_str())).collect();
    files.push(("c/client.py", client));
    assert_eq!(run(&files).from("client.ping"), 2);
    let six: Vec<(String, String)> = (0..6)
        .map(|i| (format!("s{i}/schema.py"), server(i)))
        .collect();
    let mut files: Vec<(&str, &str)> =
        six.iter().map(|(p, b)| (p.as_str(), b.as_str())).collect();
    files.push(("c/client.py", client));
    assert_eq!(run(&files).from("client.ping"), 0);
}

#[test]
fn a_client_with_no_server_in_the_tree_links_nothing() {
    let r = run(&[(
        "web/App.tsx",
        r#"import { gql, useQuery } from "@apollo/client";

export function App() {
  return useQuery(gql`query { viewer { login } }`);
}
"#,
    )]);
    assert!(r.edges.is_empty(), "{:#?}", r.edges);
}

#[test]
fn a_document_name_follows_the_import() {
    let r = run(&[
        ("server/resolvers.ts", TS_RESOLVERS),
        ("web/a.ts", "export const Q = `\n  query A { books }\n`;\n"),
        (
            "web/b.ts",
            "export const Q = `\n  query B { authors }\n`;\n",
        ),
        (
            "web/use.ts",
            r#"import { Q } from "./b";
import { graphql } from "./client";

export function load() {
  return graphql(Q);
}
"#,
        ),
    ]);
    assert!(r.linked("load", "listAuthors"), "{:#?}", r.edges);
    assert_eq!(r.from("load"), 1, "{:#?}", r.edges);
}
