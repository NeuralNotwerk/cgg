//! Names in the interface languages: Protobuf scopes and imports, Smithy
//! namespaces and `use`, GraphQL extensions, `$ref` in OpenAPI and AsyncAPI,
//! and the handlers a smithy-rs server registers.
//! Each row is a small tree with every edge its graph must have, and no
//! other; ` ?` follows an edge that is not `high`.

use assert_cmd::Command;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use tempfile::TempDir;

/// `(name, files, edges)`.
pub(crate) type Row = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static [&'static str],
);

const ROWS: &[Row] = &[
    (
        "proto_nested",
        &[(
            "a.proto",
            r#"syntax = "proto3";
package a.v1;
message Outer { message Inner { Leaf l = 1; } message Leaf { int32 x = 1; } Inner i = 1; map<string, Val> m = 2; oneof k { Val v = 3; Color c = 4; } enum Color { R = 0; } }
message Val { int32 x = 1; }
message Other { message Inner { int32 z = 1; } Inner i = 1; Outer.Inner oi = 2; }
"#,
        )],
        &[
            r#"a.proto:a.v1.Other -> a.proto:a.v1.Other.Inner"#,
            r#"a.proto:a.v1.Other -> a.proto:a.v1.Outer.Inner"#,
            r#"a.proto:a.v1.Outer -> a.proto:a.v1.Outer.Color"#,
            r#"a.proto:a.v1.Outer -> a.proto:a.v1.Outer.Inner"#,
            r#"a.proto:a.v1.Outer -> a.proto:a.v1.Val"#,
            r#"a.proto:a.v1.Outer.Inner -> a.proto:a.v1.Outer.Leaf"#,
        ],
    ),
    (
        "proto_two_packages",
        &[
            (
                "a.proto",
                r#"syntax = "proto3";
package a;
message Req { int32 x = 1; }
service S { rpc Get(Req) returns (Req); }
"#,
            ),
            (
                "b.proto",
                r#"syntax = "proto3";
package b;
message Req { int32 x = 1; }
service S { rpc Get(Req) returns (a.Req); }
message Use { Req r = 1; .a.Req q = 2; }
"#,
            ),
        ],
        &[
            r#"a.proto:a.S.Get -> a.proto:a.Req"#,
            r#"b.proto:b.S.Get -> a.proto:a.Req ?"#,
            r#"b.proto:b.S.Get -> b.proto:b.Req"#,
            r#"b.proto:b.Use -> a.proto:a.Req ?"#,
            r#"b.proto:b.Use -> b.proto:b.Req"#,
        ],
    ),
    (
        "proto_relative",
        &[
            (
                "a.proto",
                r#"syntax = "proto3";
package foo.common;
message Status { int32 x = 1; }
"#,
            ),
            (
                "b.proto",
                r#"syntax = "proto3";
package foo.api;
import "a.proto";
message R { common.Status s = 1; foo.common.Status t = 2; }
"#,
            ),
            (
                "c.proto",
                r#"syntax = "proto3";
package bar;
import "a.proto";
message Status { int32 y = 1; }
message R { foo.common.Status s = 1; Status t = 2; }
"#,
            ),
        ],
        &[
            r#"b.proto:foo.api.R -> a.proto:foo.common.Status"#,
            r#"c.proto:bar.R -> a.proto:foo.common.Status"#,
            r#"c.proto:bar.R -> c.proto:bar.Status"#,
        ],
    ),
    (
        "proto_outside",
        &[(
            "a.proto",
            r#"syntax = "proto2";
package x;
import "google/protobuf/any.proto";
import "google/protobuf/descriptor.proto";
message Base { extensions 100 to 199; optional group Grp = 1 { optional Leaf l = 2; } }
message Leaf {}
message Any { }
extend Base { optional Leaf lf = 100; }
extend google.protobuf.FieldOptions { optional Leaf opt = 50000; }
message H { optional google.protobuf.Any a = 1; optional Any b = 2; }
"#,
        )],
        &[
            r#"a.proto:x.Base -> a.proto:x.Leaf"#,
            r#"a.proto:x.H -> a.proto:x.Any"#,
        ],
    ),
    (
        "proto_streams",
        &[(
            "a.proto",
            r#"syntax = "proto3";
message M { Missing m = 1; Self s = 2; }
message Self { Self next = 1; }
service Svc { rpc A(M) returns (stream Self) { option (google.api.http) = { get: "/v1" }; } rpc B(stream M) returns (Self); }
"#,
        )],
        &[
            r#"a.proto:M -> a.proto:Self"#,
            r#"a.proto:Self -> a.proto:Self"#,
            r#"a.proto:Svc.A -> a.proto:M"#,
            r#"a.proto:Svc.A -> a.proto:Self"#,
            r#"a.proto:Svc.B -> a.proto:M"#,
            r#"a.proto:Svc.B -> a.proto:Self"#,
        ],
    ),
    (
        "proto_versions",
        &[
            (
                "v1/a.proto",
                r#"syntax = "proto3";
package svc.v1;
message Item { int32 x = 1; }
message List { repeated Item items = 1; }
"#,
            ),
            (
                "v2/a.proto",
                r#"syntax = "proto3";
package svc.v2;
message Item { int32 x = 1; }
message List { repeated Item items = 1; svc.v1.Item old = 2; v1.Item o2 = 3; }
"#,
            ),
        ],
        &[
            r#"v1/a.proto:svc.v1.List -> v1/a.proto:svc.v1.Item"#,
            r#"v2/a.proto:svc.v2.List -> v1/a.proto:svc.v1.Item ?"#,
            r#"v2/a.proto:svc.v2.List -> v2/a.proto:svc.v2.Item"#,
        ],
    ),
    (
        "proto_import_path",
        &[
            (
                "x/a.proto",
                r#"syntax = "proto3";
message Item { int32 x = 1; }
"#,
            ),
            (
                "y/a.proto",
                r#"syntax = "proto3";
message Item { int32 x = 1; }
"#,
            ),
            (
                "y/b.proto",
                r#"syntax = "proto3";
import "y/a.proto";
message L { Item i = 1; }
"#,
            ),
        ],
        &[r#"y/b.proto:L -> y/a.proto:Item"#],
    ),
    (
        "proto_not_imported",
        &[
            (
                "a.proto",
                r#"syntax = "proto3";
package q;
message A { B b = 1; }
"#,
            ),
            (
                "b.proto",
                r#"syntax = "proto3";
package q;
message B { A a = 1; }
"#,
            ),
        ],
        &[
            r#"a.proto:q.A -> b.proto:q.B ?"#,
            r#"b.proto:q.B -> a.proto:q.A ?"#,
        ],
    ),
    (
        "proto_public_import",
        &[
            (
                "a.proto",
                r#"syntax = "proto3";
package r;
import public "b.proto";
message A { s.B b = 1; }
"#,
            ),
            (
                "b.proto",
                r#"syntax = "proto3";
package r.s;
message B { int32 x = 1; }
"#,
            ),
            (
                "c.proto",
                r#"syntax = "proto3";
package z;
import "a.proto";
message C { r.s.B b = 1; r.A a = 2; .r.A q = 3; }
"#,
            ),
        ],
        &[
            r#"a.proto:r.A -> b.proto:r.s.B"#,
            r#"c.proto:z.C -> a.proto:r.A"#,
            r#"c.proto:z.C -> b.proto:r.s.B"#,
        ],
    ),
    (
        "proto_innermost_scope",
        &[
            (
                "a.proto",
                r#"syntax = "proto3";
package foo.bar;
message M { foo.X x = 1; bar.Y y = 2; }
message Y {}
message foo { }
"#,
            ),
            (
                "b.proto",
                r#"syntax = "proto3";
package foo;
message X {}
"#,
            ),
        ],
        &[
            r#"a.proto:foo.bar.M -> a.proto:foo.bar.Y"#,
            r#"a.proto:foo.bar.M -> b.proto:foo.X ?"#,
        ],
    ),
    (
        "proto_editions",
        &[(
            "a.proto",
            r#"edition = "2023";
package e;
/* c */ message A { option deprecated = true; repeated
   B b = 1 [deprecated = true]; oneof o { B c = 2; C.D d = 3; } reserved 5; map<int32, C.D> m = 6; }
message B { enum K { Z = 0; } K k = 1; }
message C { message D { K2 k = 1; } enum K2 { Y = 0; } }
service S { option (x) = 1; rpc F(stream A) returns (stream C.D) {} }
"#,
        )],
        &[
            r#"a.proto:e.A -> a.proto:e.B"#,
            r#"a.proto:e.A -> a.proto:e.C.D"#,
            r#"a.proto:e.B -> a.proto:e.B.K"#,
            r#"a.proto:e.C.D -> a.proto:e.C.K2"#,
            r#"a.proto:e.S.F -> a.proto:e.A"#,
            r#"a.proto:e.S.F -> a.proto:e.C.D"#,
        ],
    ),
    (
        "proto_two_copies",
        &[
            (
                "v.proto",
                r#"syntax = "proto3";
import "common.proto";
message V { c.T t = 1; }
"#,
            ),
            (
                "one/common.proto",
                r#"syntax = "proto3";
package c;
message T {}
"#,
            ),
            (
                "one/u.proto",
                r#"syntax = "proto3";
import "common.proto";
message U { c.T t = 1; }
"#,
            ),
            (
                "two/common.proto",
                r#"syntax = "proto3";
package c;
message T {}
"#,
            ),
        ],
        &[
            r#"one/u.proto:U -> one/common.proto:c.T"#,
            r#"v.proto:V -> one/common.proto:c.T ?"#,
            r#"v.proto:V -> two/common.proto:c.T ?"#,
        ],
    ),
    (
        "proto_own_status",
        &[(
            "a.proto",
            r#"syntax = "proto3";
package k;
message Status {}
message M { google.rpc.Status s = 1; Status t = 2; }
"#,
        )],
        &[r#"a.proto:k.M -> a.proto:k.Status"#],
    ),
    (
        "graphql_extend",
        &[(
            "s.graphql",
            r#"schema { query: Query mutation: Mut }
type Query { me(a: In = {x: 1}): User! @auth(role: ADMIN) all: [[Res!]!] }
type Mut { a(i: In!): User }
interface Node { id: ID }
interface Ent implements Node { id: ID owner: User }
type User implements Node & Ent { id: ID d: Date }
extend type User { pets: [Pet] }
extend type Query { pet(id: ID): Pet }
input In { x: Int n: In2 }
input In2 { y: Int r: Role }
enum Role { ADMIN }
extend enum Role { USER }
union Res = | User | Pet
extend union Res = Cat
type Pet { n: String }
type Cat { n: String }
scalar Date @specifiedBy(url: "x")
directive @auth(role: Role) on FIELD_DEFINITION
extend interface Node { r: Role }
extend input In { z: Date }
extend schema { subscription: Sub }
type Sub { u: User }
"#,
        )],
        &[
            r#"s.graphql:Ent -> s.graphql:Node@4"#,
            r#"s.graphql:Ent -> s.graphql:User@6"#,
            r#"s.graphql:In2 -> s.graphql:Role@11"#,
            r#"s.graphql:In@20 -> s.graphql:Date"#,
            r#"s.graphql:In@20 -> s.graphql:In@9"#,
            r#"s.graphql:In@9 -> s.graphql:In2"#,
            r#"s.graphql:Mut -> s.graphql:In@9"#,
            r#"s.graphql:Mut -> s.graphql:User@6"#,
            r#"s.graphql:Node@19 -> s.graphql:Node@4"#,
            r#"s.graphql:Node@19 -> s.graphql:Role@11"#,
            r#"s.graphql:Query@2 -> s.graphql:In@9"#,
            r#"s.graphql:Query@2 -> s.graphql:Res@13"#,
            r#"s.graphql:Query@2 -> s.graphql:User@6"#,
            r#"s.graphql:Query@8 -> s.graphql:Pet"#,
            r#"s.graphql:Query@8 -> s.graphql:Query@2"#,
            r#"s.graphql:Res@13 -> s.graphql:Pet"#,
            r#"s.graphql:Res@13 -> s.graphql:User@6"#,
            r#"s.graphql:Res@14 -> s.graphql:Cat"#,
            r#"s.graphql:Res@14 -> s.graphql:Res@13"#,
            r#"s.graphql:Role@12 -> s.graphql:Role@11"#,
            r#"s.graphql:Sub -> s.graphql:User@6"#,
            r#"s.graphql:User@6 -> s.graphql:Date"#,
            r#"s.graphql:User@6 -> s.graphql:Ent"#,
            r#"s.graphql:User@6 -> s.graphql:Node@4"#,
            r#"s.graphql:User@7 -> s.graphql:Pet"#,
            r#"s.graphql:User@7 -> s.graphql:User@6"#,
        ],
    ),
    (
        "graphql_two_files",
        &[
            (
                "a.graphql",
                r#"type Query { user: User }
extend type User { x: Post }
"#,
            ),
            (
                "b.graphql",
                r#"type User { id: ID }
type Post { id: ID }
"#,
            ),
        ],
        &[
            r#"a.graphql:Query -> b.graphql:User"#,
            r#"a.graphql:User -> b.graphql:Post"#,
            r#"a.graphql:User -> b.graphql:User"#,
        ],
    ),
    (
        "graphql_two_schemas",
        &[
            (
                "one/s.graphql",
                r#"type User { a: Pet }
type Pet { a: Int }
type Q1 { u: User }
"#,
            ),
            (
                "two/s.graphql",
                r#"type User { a: Pet }
type Pet { a: Int }
"#,
            ),
            (
                "two/t.graphql",
                r#"type Q2 { u: User }
"#,
            ),
        ],
        &[
            r#"one/s.graphql:Q1 -> one/s.graphql:User"#,
            r#"one/s.graphql:User -> one/s.graphql:Pet"#,
            r#"two/s.graphql:User -> two/s.graphql:Pet"#,
            r#"two/t.graphql:Q2 -> two/s.graphql:User ?"#,
        ],
    ),
    (
        "graphql_operations",
        &[(
            "s.graphql",
            r#"type User { id: ID }
query GetUser($i: In) { user(i: $i) { ...F ... on User { id } } }
fragment F on User { id }
input In { x: Int }
"#,
        )],
        &[],
    ),
    (
        "graphql_forms",
        &[(
            "s.graphqls",
            r#""""desc"""
type A implements N & M @key(fields: "id") { "d" b(x: I! = {a: 1}, y: [E!]): [B!]! @deprecated(reason: "x") }
interface N { id: ID }
interface M implements N { id: ID }
input I { a: Int, i: [I] }
enum E { X @deprecated }
union B = A | C
type C { s: S, String: String }
scalar S
subscription X { a }
"#,
        )],
        &[
            r#"s.graphqls:A -> s.graphqls:B"#,
            r#"s.graphqls:A -> s.graphqls:E"#,
            r#"s.graphqls:A -> s.graphqls:I"#,
            r#"s.graphqls:A -> s.graphqls:M"#,
            r#"s.graphqls:A -> s.graphqls:N"#,
            r#"s.graphqls:B -> s.graphqls:A"#,
            r#"s.graphqls:B -> s.graphqls:C"#,
            r#"s.graphqls:C -> s.graphqls:S"#,
            r#"s.graphqls:I -> s.graphqls:I"#,
            r#"s.graphqls:M -> s.graphqls:N"#,
        ],
    ),
    (
        "graphql_extension_only",
        &[
            (
                "x/q.graphql",
                r#"type Query { u: User }
"#,
            ),
            (
                "x/u.graphql",
                r#"extend type User { a: Int }
"#,
            ),
            (
                "y/u.graphql",
                r#"extend type User @key(fields: "id") { id: ID! }
"#,
            ),
        ],
        &[r#"x/q.graphql:Query -> x/u.graphql:User ?"#],
    ),
    (
        "openapi_components",
        &[(
            "api.yaml",
            r#"openapi: 3.0.0
paths:
  /p:
    parameters:
      - $ref: '#/components/parameters/Lim'
    get:
      operationId: getP
      responses:
        '200': {$ref: '#/components/responses/Ok'}
      callbacks:
        onEv:
          $ref: '#/components/callbacks/Cb'
      security: [{key: []}]
components:
  parameters:
    Lim: {name: l, in: query, schema: {$ref: '#/components/schemas/Int'}}
  responses:
    Ok: {content: {application/json: {schema: {$ref: '#/components/schemas/Pet'}, examples: {a: {$ref: '#/components/examples/Pet'}}}}}
  callbacks:
    Cb: {'{$url}': {post: {operationId: cbPost, requestBody: {$ref: '#/components/requestBodies/Pet'}}}}
  requestBodies:
    Pet: {content: {application/json: {schema: {$ref: '#/components/schemas/Pet'}}}}
  examples:
    Pet: {value: 1}
  links:
    L: {operationId: getP}
  securitySchemes:
    key: {type: apiKey}
  schemas:
    Int: {type: integer}
    Pet: {allOf: [{$ref: '#/components/schemas/Base'}, {type: object, properties: {o: {$ref: '#/components/schemas/Own'}}}], discriminator: {propertyName: t, mapping: {cat: '#/components/schemas/Cat', dog: Dog}}}
    Base: {type: object}
    Own: {type: object}
    Cat: {allOf: [{$ref: '#/components/schemas/Pet'}]}
    Dog: {type: object}
"#,
        )],
        &[
            r#"api.yaml:Cat -> api.yaml:Pet@31"#,
            r#"api.yaml:Cb -> api.yaml:Pet@22"#,
            r#"api.yaml:Lim -> api.yaml:Int"#,
            r#"api.yaml:Ok -> api.yaml:Pet@31"#,
            r#"api.yaml:Pet@22 -> api.yaml:Pet@31"#,
            r#"api.yaml:Pet@31 -> api.yaml:Base"#,
            r#"api.yaml:Pet@31 -> api.yaml:Cat"#,
            r#"api.yaml:Pet@31 -> api.yaml:Dog"#,
            r#"api.yaml:Pet@31 -> api.yaml:Own"#,
            r#"api.yaml:getP -> api.yaml:Cb"#,
            r#"api.yaml:getP -> api.yaml:Ok"#,
        ],
    ),
    (
        "openapi_files",
        &[
            (
                "api.yaml",
                r#"openapi: 3.0.0
paths:
  /a: {$ref: 'paths/a.yaml'}
  /b:
    get:
      operationId: b
      responses: {'200': {content: {x: {schema: {$ref: './common.yaml#/components/schemas/Err'}}}}}
    post:
      operationId: bp
      responses: {'200': {content: {x: {schema: {$ref: 'schemas/Pet.yaml'}}}}}
components:
  schemas:
    Err: {type: object}
"#,
            ),
            (
                "common.yaml",
                r#"openapi: 3.0.0
paths: {}
components: {schemas: {Err: {type: string}}}
"#,
            ),
            (
                "paths/a.yaml",
                r#"get: {operationId: a}
"#,
            ),
            (
                "schemas/Pet.yaml",
                r#"type: object
"#,
            ),
        ],
        &[r#"api.yaml:b -> common.yaml:Err"#],
    ),
    (
        "openapi_other_document",
        &[
            (
                "a.yaml",
                r#"openapi: 3.0.0
paths: {}
components: {schemas: {Pet: {type: object}}}
"#,
            ),
            (
                "b.yaml",
                r#"openapi: 3.0.0
paths: {/x: {get: {operationId: gx, responses: {'200': {content: {j: {schema: {$ref: '#/components/schemas/Pet'}}}}}}}}
components: {schemas: {Q: {type: object}}}
"#,
            ),
        ],
        &[],
    ),
    (
        "openapi_31",
        &[(
            "a.json",
            r##"{"openapi":"3.1.0","paths":{"/a":{"get":{"operationId":"ga","responses":{"200":{"$ref":"#/components/responses/R"}}}}},"webhooks":{"ev":{"post":{"requestBody":{"$ref":"#/components/requestBodies/R"}}}},
"components":{"responses":{"R":{"description":"x"}},"requestBodies":{"R":{}},"pathItems":{"PI":{"get":{"operationId":"pi","responses":{"200":{"$ref":"#/components/responses/R"}}}}},"schemas":{"S":{"$defs":{"In":{"type":"object"}},"properties":{"a":{"$ref":"#/components/schemas/S/$defs/In"}}},"a/b":{"type":"object"},"T":{"properties":{"q":{"$ref":"#/components/schemas/a~1b"}}}}}}
"##,
        )],
        &[
            r#"a.json:PI -> a.json:R@2"#,
            r#"a.json:T -> a.json:a/b"#,
            r#"a.json:ev -> a.json:R@2"#,
            r#"a.json:ga -> a.json:R@2"#,
        ],
    ),
    (
        "swagger_2",
        &[(
            "s.json",
            r##"{"swagger":"2.0","paths":{"/a":{"get":{"operationId":"ga","parameters":[{"$ref":"#/parameters/P"}],"responses":{"200":{"$ref":"#/responses/R"}}}}},"parameters":{"P":{"in":"body","schema":{"$ref":"#/definitions/D"}}},"responses":{"R":{"schema":{"$ref":"#/definitions/D"}}},"definitions":{"D":{"type":"object"}}}
"##,
        )],
        &[
            r#"s.json:P -> s.json:D"#,
            r#"s.json:R -> s.json:D"#,
            r#"s.json:ga -> s.json:P"#,
            r#"s.json:ga -> s.json:R"#,
        ],
    ),
    (
        "openapi_pointers",
        &[
            (
                "api.yml",
                r##"openapi: "3.1.0"
x-common: &c
  $ref: '#/components/schemas/A'
paths:
  "/a/{id}":
    get:
      operationId: getA
      parameters: [{$ref: "#/components/parameters/P"}]
      responses:
        "200":
          content: {j: {schema: *c}}
        default: {$ref: "#/components/responses/E"}
    put:
      responses: {"200": {$ref: "#/paths/~1a~1%7Bid%7D/get/responses/200"}}
  /b: {post: {requestBody: {content: {j: {schema: {oneOf: [{$ref: "#/components/schemas/A"}, {$ref: "#/components/schemas/B.C"}]}}}}}}
components:
  parameters: {P: {name: id, in: path}}
  responses: {E: {description: x, headers: {H: {$ref: "#/components/headers/H"}}}}
  headers: {H: {schema: {$ref: "#/components/schemas/A"}}}
  schemas:
    A: {type: object, properties: {$ref: {type: string}, next: {$ref: "#/components/schemas/A"}}}
    B.C: {anyOf: [{$ref: "#/components/schemas/A"}], $ref: "other.json#/components/schemas/Z"}
"##,
            ),
            (
                "other.json",
                r#"{"openapi": "3.0.0", "paths": {}, "components": {"schemas": {"Z": {"allOf": [{"$ref": "api.yml#/components/schemas/A"}]}, "A": {"type": "string"}}}}
"#,
            ),
        ],
        &[
            r#"api.yml:A -> api.yml:A"#,
            r#"api.yml:B.C -> api.yml:A"#,
            r#"api.yml:B.C -> other.json:Z"#,
            r#"api.yml:E -> api.yml:H"#,
            r#"api.yml:H -> api.yml:A"#,
            r#"api.yml:POST /b -> api.yml:A"#,
            r#"api.yml:POST /b -> api.yml:B.C"#,
            r#"api.yml:PUT /a/{id} -> api.yml:getA"#,
            r#"api.yml:getA -> api.yml:E"#,
            r#"api.yml:getA -> api.yml:P"#,
            r#"other.json:Z -> api.yml:A"#,
        ],
    ),
    (
        "openapi_escaped_slashes",
        &[(
            "a.json",
            r##"{"openapi":"3.0.0","paths":{"\/a":{"get":{"responses":{"401":{"$ref":"#\/components\/responses\/401"}}}}},"components":{"responses":{"401":{"description":"x"}}}}
"##,
        )],
        &[r#"a.json:GET /a -> a.json:401"#],
    ),
    (
        "asyncapi_2",
        &[(
            "a.yaml",
            r#"asyncapi: 2.6.0
channels:
  c/x:
    $ref: '#/components/channels/CX'
  c/y:
    parameters: {id: {$ref: '#/components/parameters/Id'}}
    publish: {operationId: onY, message: {oneOf: [{$ref: '#/components/messages/M'}]}}
components:
  channels:
    CX: {subscribe: {message: {$ref: '#/components/messages/M'}, traits: [{$ref: '#/components/operationTraits/T'}]}}
  operationTraits: {T: {bindings: {}}}
  messageTraits: {T: {headers: {$ref: '#/components/schemas/H'}}}
  messages: {M: {payload: {$ref: '#/components/schemas/M'}, traits: [{$ref: '#/components/messageTraits/T'}]}}
  parameters: {Id: {schema: {type: string}}}
  schemas: {M: {type: object}, H: {type: object}}
"#,
        )],
        &[
            r#"a.yaml:CX -> a.yaml:M@13"#,
            r#"a.yaml:CX -> a.yaml:T@11"#,
            r#"a.yaml:M@13 -> a.yaml:M@15"#,
            r#"a.yaml:M@13 -> a.yaml:T@12"#,
            r#"a.yaml:T@12 -> a.yaml:H"#,
            r#"a.yaml:c/x -> a.yaml:CX"#,
            r#"a.yaml:c/y -> a.yaml:Id"#,
            r#"a.yaml:c/y -> a.yaml:M@13"#,
        ],
    ),
    (
        "asyncapi_3",
        &[(
            "a.yaml",
            r#"asyncapi: 3.0.0
channels:
  user:
    address: u
    messages: {signed: {$ref: '#/components/messages/Signed'}}
operations:
  onSigned:
    action: receive
    channel: {$ref: '#/channels/user'}
    messages: [{$ref: '#/channels/user/messages/signed'}]
    reply: {channel: {$ref: '#/channels/other'}}
components:
  messages: {Signed: {payload: {$ref: '#/components/schemas/Signed'}}}
  schemas: {Signed: {type: object}}
"#,
        )],
        &[
            r#"a.yaml:Signed@13 -> a.yaml:Signed@14"#,
            r#"a.yaml:onSigned -> a.yaml:Signed@13"#,
            r#"a.yaml:onSigned -> a.yaml:user"#,
            r#"a.yaml:user -> a.yaml:Signed@13"#,
        ],
    ),
    (
        "asyncapi_inline_message",
        &[(
            "a.json",
            r##"{"asyncapi":"3.0.0","channels":{"c":{"messages":{"m":{"$ref":"#/components/messages/M"},"inl":{"payload":{"$ref":"#/components/schemas/M"}}}}},"operations":{"op":{"action":"send","channel":{"$ref":"#/channels/c"},"messages":[{"$ref":"#/channels/c/messages/m"},{"$ref":"#/channels/c/messages/inl"}]}},"components":{"messages":{"M":{"payload":{"$ref":"#/components/schemas/M"}}},"schemas":{"M":{"type":"object"}}}}
"##,
        )],
        &[
            r#"a.json:M@1 -> a.json:M@1"#,
            r#"a.json:c -> a.json:M@1"#,
            r#"a.json:op -> a.json:M@1"#,
            r#"a.json:op -> a.json:c"#,
        ],
    ),
    (
        "smithy_forms",
        &[
            (
                "a.smithy",
                r#"$version: "2"
namespace ex.a
use ex.b#Shared
use ex.b#myTrait
@mixin
structure Mx { m: Leaf }
structure Leaf {}
service Svc { version: "1" operations: [Op, ex.b#OpB] resources: [Res] errors: [Err] }
resource Res { identifiers: { id: Id } properties: { p: Leaf } read: Op create: Cr operations: [Op2] collectionOperations: [Op3] resources: [Sub] }
resource Sub {}
string Id
operation Op { input: In output: Out errors: [Err] }
operation Op2 { input := with [Mx] { a: Shared } output := { b: Leaf } }
operation Op3 {}
operation Cr {}
@myTrait structure In with [Mx] { @required s: Shared }
structure Out for Res { $id  u: U l: L mp: Mp e: E ie: IE }
union U { a: Leaf b: Shared }
list L { member: Leaf }
map Mp { key: Id value: Leaf }
enum E { A B }
intEnum IE { A = 1 }
@error("client") structure Err {}
apply Leaf @documentation("x")
"#,
            ),
            (
                "b.smithy",
                r#"$version: "2"
namespace ex.b
structure Shared { l: Leaf }
structure Leaf {}
operation OpB { input: Shared }
@trait structure myTrait {}
"#,
            ),
        ],
        &[
            r#"a.smithy:ex.a#In -> a.smithy:ex.a#Mx"#,
            r#"a.smithy:ex.a#In -> b.smithy:ex.b#Shared"#,
            r#"a.smithy:ex.a#L -> a.smithy:ex.a#Leaf"#,
            r#"a.smithy:ex.a#Mp -> a.smithy:ex.a#Id"#,
            r#"a.smithy:ex.a#Mp -> a.smithy:ex.a#Leaf"#,
            r#"a.smithy:ex.a#Mx -> a.smithy:ex.a#Leaf"#,
            r#"a.smithy:ex.a#Op -> a.smithy:ex.a#Err"#,
            r#"a.smithy:ex.a#Op -> a.smithy:ex.a#In"#,
            r#"a.smithy:ex.a#Op -> a.smithy:ex.a#Out"#,
            r#"a.smithy:ex.a#Op2 -> a.smithy:ex.a#Leaf"#,
            r#"a.smithy:ex.a#Op2 -> a.smithy:ex.a#Mx"#,
            r#"a.smithy:ex.a#Op2 -> b.smithy:ex.b#Shared"#,
            r#"a.smithy:ex.a#Out -> a.smithy:ex.a#E"#,
            r#"a.smithy:ex.a#Out -> a.smithy:ex.a#IE"#,
            r#"a.smithy:ex.a#Out -> a.smithy:ex.a#L"#,
            r#"a.smithy:ex.a#Out -> a.smithy:ex.a#Mp"#,
            r#"a.smithy:ex.a#Out -> a.smithy:ex.a#Res"#,
            r#"a.smithy:ex.a#Out -> a.smithy:ex.a#U"#,
            r#"a.smithy:ex.a#Res -> a.smithy:ex.a#Cr"#,
            r#"a.smithy:ex.a#Res -> a.smithy:ex.a#Id"#,
            r#"a.smithy:ex.a#Res -> a.smithy:ex.a#Leaf"#,
            r#"a.smithy:ex.a#Res -> a.smithy:ex.a#Op"#,
            r#"a.smithy:ex.a#Res -> a.smithy:ex.a#Op2"#,
            r#"a.smithy:ex.a#Res -> a.smithy:ex.a#Op3"#,
            r#"a.smithy:ex.a#Res -> a.smithy:ex.a#Sub"#,
            r#"a.smithy:ex.a#Svc -> a.smithy:ex.a#Err"#,
            r#"a.smithy:ex.a#Svc -> a.smithy:ex.a#Op"#,
            r#"a.smithy:ex.a#Svc -> a.smithy:ex.a#Res"#,
            r#"a.smithy:ex.a#Svc -> b.smithy:ex.b#OpB"#,
            r#"a.smithy:ex.a#U -> a.smithy:ex.a#Leaf"#,
            r#"a.smithy:ex.a#U -> b.smithy:ex.b#Shared"#,
            r#"b.smithy:ex.b#OpB -> b.smithy:ex.b#Shared"#,
            r#"b.smithy:ex.b#Shared -> b.smithy:ex.b#Leaf"#,
        ],
    ),
    (
        "smithy_two_namespaces",
        &[
            (
                "a.smithy",
                r#"namespace a
structure Item { x: Integer }
list Items { member: Item }
"#,
            ),
            (
                "b.smithy",
                r#"namespace b
structure Item { x: Integer }
list Items { member: Item }
list Far { member: a#Item }
structure H { t: smithy.api#Timestamp, String: String }
structure String {}
"#,
            ),
        ],
        &[
            r#"a.smithy:a#Items -> a.smithy:a#Item"#,
            r#"b.smithy:b#Far -> a.smithy:a#Item"#,
            r#"b.smithy:b#H -> b.smithy:b#String"#,
            r#"b.smithy:b#Items -> b.smithy:b#Item"#,
        ],
    ),
    (
        "smithy_absolute_ids",
        &[
            (
                "a.smithy",
                r#"$version: "2"
namespace n.a
use n.b#Timestamp
structure H { t: Timestamp, u: smithy.api#Timestamp, l: Ls }
list Ls { member: n.b#Timestamp }
operation Op { input: H, errors: [Er, n.b#Er2] }
@error("client")
structure Er {}
@documentation("""
 structure Fake { x: H }
""")
@tags(["a"])
structure Doc { @required @length(min: 1) h: H = {}, s: String }
"#,
            ),
            (
                "b.smithy",
                r#"$version: "2"
namespace n.b
timestamp Timestamp
@error("client")
structure Er2 {}
"#,
            ),
        ],
        &[
            r#"a.smithy:n.a#Doc -> a.smithy:n.a#H"#,
            r#"a.smithy:n.a#H -> a.smithy:n.a#Ls"#,
            r#"a.smithy:n.a#H -> b.smithy:n.b#Timestamp"#,
            r#"a.smithy:n.a#Ls -> b.smithy:n.b#Timestamp"#,
            r#"a.smithy:n.a#Op -> a.smithy:n.a#Er"#,
            r#"a.smithy:n.a#Op -> a.smithy:n.a#H"#,
            r#"a.smithy:n.a#Op -> b.smithy:n.b#Er2"#,
        ],
    ),
    (
        "smithy_two_copies",
        &[
            (
                "one/m.smithy",
                r#"$version: "2"
namespace same
structure X { y: Y }
"#,
            ),
            (
                "one/n.smithy",
                r#"$version: "2"
namespace same
structure Y {}
"#,
            ),
            (
                "two/n.smithy",
                r#"$version: "2"
namespace same
structure Y {}
"#,
            ),
        ],
        &[r#"one/m.smithy:same#X -> one/n.smithy:same#Y ?"#],
    ),
    (
        "smithy_1",
        &[(
            "m.smithy",
            r#"$version: "1.0"
namespace v1
service S { version: "1", operations: [A, B], resources: [R] }
resource R { identifiers: { id: I }, read: G, list: L, collectionOperations: [B] }
string I
@readonly
operation G { input: GI, output: GO, errors: [E] }
@readonly
operation L { output: GO }
operation A { input: GI }
operation B { input: GI }
structure GI { @required id: I }
structure GO { m: Mp }
map Mp { key: String, value: GI }
@error("client") structure E { m: String }
"#,
        )],
        &[
            r#"m.smithy:v1#A -> m.smithy:v1#GI"#,
            r#"m.smithy:v1#B -> m.smithy:v1#GI"#,
            r#"m.smithy:v1#G -> m.smithy:v1#E"#,
            r#"m.smithy:v1#G -> m.smithy:v1#GI"#,
            r#"m.smithy:v1#G -> m.smithy:v1#GO"#,
            r#"m.smithy:v1#GI -> m.smithy:v1#I"#,
            r#"m.smithy:v1#GO -> m.smithy:v1#Mp"#,
            r#"m.smithy:v1#L -> m.smithy:v1#GO"#,
            r#"m.smithy:v1#Mp -> m.smithy:v1#GI"#,
            r#"m.smithy:v1#R -> m.smithy:v1#B"#,
            r#"m.smithy:v1#R -> m.smithy:v1#G"#,
            r#"m.smithy:v1#R -> m.smithy:v1#I"#,
            r#"m.smithy:v1#R -> m.smithy:v1#L"#,
            r#"m.smithy:v1#S -> m.smithy:v1#A"#,
            r#"m.smithy:v1#S -> m.smithy:v1#B"#,
            r#"m.smithy:v1#S -> m.smithy:v1#R"#,
        ],
    ),
    (
        "smithy_rs_handlers",
        &[
            (
                "model/m.smithy",
                r#"$version: "2"
namespace com.ex
service Pokemon { operations: [GetSpecies, GetStorage, CheckHealth, DoNothing] }
operation GetSpecies { input: A }
operation GetStorage { input: A }
operation CheckHealth { }
operation DoNothing { }
structure A {}
"#,
            ),
            (
                "src/handlers.rs",
                r#"pub async fn check_health() {}
pub async fn get_storage() {}
pub async fn noop() {}
"#,
            ),
            (
                "src/main.rs",
                r#"use com_ex_server_sdk::{Pokemon, PokemonConfig, input, output, error};
use aws_smithy_http_server::{Extension, routing::LambdaHandler};
mod handlers;
use handlers::{check_health, get_storage as gs};

pub async fn get_species(input: input::GetSpeciesInput) -> output::GetSpeciesOutput { helper(); todo!() }
fn helper() {}
#[tokio::main]
pub async fn main() {
    let app = Pokemon::builder(PokemonConfig::builder().build())
        .get_species(get_species)
        .get_storage(gs)
        .check_health(check_health)
        .do_nothing(handlers::noop)
        .build()
        .expect("failed");
    serve(app).await;
}
"#,
            ),
        ],
        &[
            r#"model/m.smithy:com.ex#CheckHealth -> src/handlers.rs:crate::check_health ?"#,
            r#"model/m.smithy:com.ex#DoNothing -> src/handlers.rs:crate::noop ?"#,
            r#"model/m.smithy:com.ex#GetSpecies -> model/m.smithy:com.ex#A"#,
            r#"model/m.smithy:com.ex#GetSpecies -> src/main.rs:crate::get_species ?"#,
            r#"model/m.smithy:com.ex#GetStorage -> model/m.smithy:com.ex#A"#,
            r#"model/m.smithy:com.ex#Pokemon -> model/m.smithy:com.ex#CheckHealth"#,
            r#"model/m.smithy:com.ex#Pokemon -> model/m.smithy:com.ex#DoNothing"#,
            r#"model/m.smithy:com.ex#Pokemon -> model/m.smithy:com.ex#GetSpecies"#,
            r#"model/m.smithy:com.ex#Pokemon -> model/m.smithy:com.ex#GetStorage"#,
            r#"src/main.rs:crate::get_species -> src/main.rs:crate::helper"#,
        ],
    ),
    (
        "smithy_rs_no_registration",
        &[
            (
                "model/m.smithy",
                r#"$version: "2"
namespace com.ex
service Pokemon { operations: [GetSpecies] }
operation GetSpecies { input: A }
structure A {}
"#,
            ),
            (
                "src/main.rs",
                r#"struct B;
impl B { fn get_species(self, f: fn()) -> B { self } }
fn cb() {}
fn main() { let b = B; b.get_species(cb); }
"#,
            ),
        ],
        &[
            r#"model/m.smithy:com.ex#GetSpecies -> model/m.smithy:com.ex#A"#,
            r#"model/m.smithy:com.ex#Pokemon -> model/m.smithy:com.ex#GetSpecies"#,
            r#"src/main.rs:crate::main -> src/main.rs:crate::B::get_species"#,
        ],
    ),
    (
        "smithy_rs_two_services",
        &[
            (
                "m.smithy",
                r#"$version: "2"
namespace com.ex
service Shop { operations: [Ping], resources: [Item] }
service Admin { operations: [Ping] }
resource Item { read: GetItem }
@readonly
operation GetItem { input: A }
operation Ping {}
structure A {}
"#,
            ),
            (
                "src/main.rs",
                r#"use sdk::{Shop, ShopConfig};
async fn get_item(i: A) {}
async fn ping_it() {}
async fn admin_ping() {}
fn main() {
    let cfg = ShopConfig::builder().build();
    let app = sdk::Shop::builder::<Body, _, _, _>(cfg)
        .get_item(get_item)
        .ping(ping_it)
        .build()
        .unwrap();
    let old = Admin::builder_without_plugins::<Body>().ping(admin_ping).build_unchecked();
    serve(app, old);
}
"#,
            ),
        ],
        &[
            r#"m.smithy:com.ex#Admin -> m.smithy:com.ex#Ping"#,
            r#"m.smithy:com.ex#GetItem -> m.smithy:com.ex#A"#,
            r#"m.smithy:com.ex#GetItem -> src/main.rs:crate::get_item ?"#,
            r#"m.smithy:com.ex#Item -> m.smithy:com.ex#GetItem"#,
            r#"m.smithy:com.ex#Ping -> src/main.rs:crate::admin_ping ?"#,
            r#"m.smithy:com.ex#Ping -> src/main.rs:crate::ping_it ?"#,
            r#"m.smithy:com.ex#Shop -> m.smithy:com.ex#Item"#,
            r#"m.smithy:com.ex#Shop -> m.smithy:com.ex#Ping"#,
        ],
    ),
    (
        "smithy_rs_other_builders",
        &[
            (
                "m.smithy",
                r#"$version: "2"
namespace com.ex
service Shop { operations: [GetItem] }
operation GetItem {}
"#,
            ),
            (
                "src/main.rs",
                r#"struct Other;
impl Other { fn builder() -> Self { Other } fn get_item(self, f: fn()) -> Self { self } }
fn get_item() {}
fn shop() {}
fn main() {
    Other::builder().get_item(get_item);
    Shop::new().get_item(get_item);
    Shop::builder().layer(shop);
}
"#,
            ),
        ],
        &[
            r#"m.smithy:com.ex#Shop -> m.smithy:com.ex#GetItem"#,
            r#"src/main.rs:crate::main -> src/main.rs:crate::Other::builder"#,
            r#"src/main.rs:crate::main -> src/main.rs:crate::Other::get_item ?"#,
        ],
    ),
    (
        "smithy_rs_two_models",
        &[
            (
                "a/m.smithy",
                r#"$version: "2"
namespace a
service Shop { operations: [GetItem] }
operation GetItem {}
"#,
            ),
            (
                "a/src/main.rs",
                r#"fn h() {}
fn main() { Shop::builder(c()).get_item(h).build(); }
"#,
            ),
            (
                "b/m.smithy",
                r#"$version: "2"
namespace b
service Shop { operations: [GetItem] }
operation GetItem {}
"#,
            ),
        ],
        &[
            r#"a/m.smithy:a#GetItem -> a/src/main.rs:crate::h ?"#,
            r#"a/m.smithy:a#Shop -> a/m.smithy:a#GetItem"#,
            r#"b/m.smithy:b#Shop -> b/m.smithy:b#GetItem"#,
        ],
    ),
    (
        "openapi_operation_ids",
        &[
            (
                "api.yaml",
                r#"openapi: 3.0.0
paths:
  /a: {get: {operationId: app.api.list_a, responses: {'200': {$ref: '#/components/responses/R'}}}}
components: {responses: {R: {description: x}}, callbacks: {C: {'{$u}': {post: {operationId: app.api.cb}}}}}
"#,
            ),
            (
                "app/api.py",
                r#"def list_a(): return 1
def cb(): return 2
"#,
            ),
        ],
        &[
            r#"api.yaml:app.api.list_a -> api.yaml:R"#,
            r#"api.yaml:app.api.list_a -> app/api.py:api.list_a ?"#,
        ],
    ),
];

#[test]
fn a_reference_reaches_the_definition_its_scope_names() {
    check(ROWS);
}

/// Every edge as `file:src -> file:dst`, with ` ?` after one that is not
/// `high` and `@line` after a name its file has twice.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let tmp = TempDir::new().unwrap();
    for (name, body) in files {
        let p = tmp.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .current_dir(tmp.path())
        .args([".", "-t", "json", "-q"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let callables = doc["callables"].as_object().unwrap();
    let mut named: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for c in callables.values() {
        let key = (
            c["file"].as_str().unwrap(),
            c["qualified_name"].as_str().unwrap(),
        );
        *named.entry(key).or_default() += 1;
    }
    let node = |id: &serde_json::Value| {
        let c = &callables[id.as_str().unwrap()];
        let (file, name) = (
            c["file"].as_str().unwrap(),
            c["qualified_name"].as_str().unwrap(),
        );
        let path = doc["files"][file]["path"].as_str().unwrap();
        let line = if named[&(file, name)] > 1 {
            format!("@{}", c["start_line"])
        } else {
            String::new()
        };
        format!("{path}:{name}{line}")
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let sure = e["confidence"] == "high";
            let mark = if sure { "" } else { " ?" };
            format!("{} -> {}{mark}", node(&e["src"]), node(&e["dst"]))
        })
        .collect()
}

/// Every row's graph has its edges and no others.
pub(crate) fn check(rows: &[Row]) {
    let mut wrong = Vec::new();
    for (name, files, want) in rows {
        let got = edges(files);
        let want: BTreeSet<String> = want.iter().map(|e| e.to_string()).collect();
        if got != want {
            wrong.push(format!(
                "{name}: missing {:?}, extra {:?}",
                want.difference(&got).collect::<Vec<_>>(),
                got.difference(&want).collect::<Vec<_>>()
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
