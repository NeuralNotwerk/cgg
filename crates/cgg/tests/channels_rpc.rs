//! Client ↔ server links of other RPC systems (`frameworks::channels`,
//! `cgg_lang::bridges`): GWT RPC, Godot `Rpc`, Azure Durable Functions,
//! AWS Lambda `Invoke` and Cloudflare Workers RPC.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

type Edges = BTreeSet<(String, String, String, String)>;

/// `(caller, callee, via family, resolver)` of every edge, and the entry
/// node names.
fn run(files: &[(&str, &str)]) -> (Edges, Vec<String>) {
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
    let edges = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["via"]["family"].as_str().unwrap_or("").to_string(),
                e["resolver"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let entries = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .filter_map(|c| c["qualified_name"].as_str())
        .filter(|q| q.starts_with("<framework-entry>::"))
        .map(str::to_string)
        .collect();
    (edges, entries)
}

fn linked(e: &Edges, from: &str, to: &str, via: &str) -> bool {
    e.iter().any(|(s, d, v, r)| {
        s.ends_with(from) && d.ends_with(to) && v == via && r == "channel"
    })
}

fn channel_count(e: &Edges, via: &str) -> usize {
    e.iter()
        .filter(|(_, _, v, r)| v == via && r == "channel")
        .count()
}

#[test]
fn gwt_async_proxy_reaches_the_service_implementation() {
    let (e, entries) = run(&[
        (
            "client/GreetingService.java",
            r#"package com.example.client;

import com.google.gwt.user.client.rpc.RemoteService;

public interface GreetingService extends RemoteService {
    String greetServer(String name);
}
"#,
        ),
        (
            "client/App.java",
            r#"package com.example.client;

import com.google.gwt.core.client.GWT;
import com.google.gwt.user.client.rpc.AsyncCallback;

public class App {
    private final GreetingServiceAsync greetingService = GWT.create(GreetingService.class);
    private OtherAsync other;

    void send(String name) {
        greetingService.greetServer(name, null);
    }

    void elsewhere() {
        other.greetServer("x", null);
    }
}
"#,
        ),
        (
            "server/GreetingServiceImpl.java",
            r#"package com.example.server;

import com.example.client.GreetingService;
import com.google.gwt.user.server.rpc.RemoteServiceServlet;

public class GreetingServiceImpl extends RemoteServiceServlet implements GreetingService {
    public String greetServer(String input) {
        return escape(input);
    }

    private String escape(String s) {
        return s;
    }
}
"#,
        ),
    ]);
    assert!(
        entries.iter().any(|n| n
            .ends_with("gwt-rpc::com.example.server.GreetingServiceImpl.greetServer")),
        "{entries:#?}"
    );
    assert!(
        !entries.iter().any(|n| n.ends_with("escape")),
        "{entries:#?}"
    );
    // The proxy call reaches the implementation (by `cross-file` or by
    // the channel: whichever binds first); `OtherAsync` reaches nothing.
    assert!(
        e.iter().any(|(s, d, _, _)| s.ends_with("App.send")
            && d.ends_with("GreetingServiceImpl.greetServer")),
        "{e:#?}"
    );
    assert!(
        !e.iter()
            .any(|(s, _, v, _)| s.ends_with("App.elsewhere") && v == "gwt-rpc"),
        "{e:#?}"
    );
}

#[test]
fn godot_rpc_reaches_the_annotated_method_of_the_named_class() {
    let (e, entries) = run(&[
        (
            "Paddle.cs",
            r#"using Godot;

public partial class Paddle : Area2D
{
    [Rpc(MultiplayerApi.RpcMode.AnyPeer, CallLocal = true)]
    private void Stun() { }

    public void NotRpc() { }

    public void OnHit(Ball ball)
    {
        Rpc(MethodName.Stun);
        ball.Rpc(Ball.MethodName.Bounce, 1);
        Rpc(MethodName.NotRpc);
    }
}
"#,
        ),
        (
            "Ball.cs",
            r#"using Godot;

public partial class Ball : Area2D
{
    [Rpc(MultiplayerApi.RpcMode.AnyPeer)]
    private void Bounce(int dir) { }

    [Rpc]
    private void Stun() { }

    [Rpc]
    private void Reset() { }

    public void Tick()
    {
        Rpc(nameof(Reset));
        RpcId(1, "Reset");
    }
}
"#,
        ),
    ]);
    let via = "godot-rpc";
    assert!(linked(&e, "Paddle.OnHit", "Paddle.Stun", via), "{e:#?}");
    assert!(linked(&e, "Paddle.OnHit", "Ball.Bounce", via), "{e:#?}");
    assert!(linked(&e, "Ball.Tick", "Ball.Reset", via), "{e:#?}");
    // `Rpc(MethodName.Stun)` in `Paddle` is Paddle's, never Ball's.
    assert!(!linked(&e, "Paddle.OnHit", "Ball.Stun", via), "{e:#?}");
    // A method without `[Rpc]` is no RPC target.
    assert!(!linked(&e, "Paddle.OnHit", "Paddle.NotRpc", via), "{e:#?}");
    assert!(
        entries.iter().any(|n| n.ends_with("godot-rpc::Ball.Reset")),
        "{entries:#?}"
    );
}

#[test]
fn durable_functions_orchestrators_reach_activities_by_name() {
    let (e, _) = run(&[
        (
            "Orchestrator.cs",
            r#"using Microsoft.Azure.Functions.Worker;
using Microsoft.DurableTask;
using Microsoft.DurableTask.Client;

public static class HelloOrchestration
{
    [Function(nameof(SayHello))]
    public static string SayHello([ActivityTrigger] string name) => name;

    [Function("Greeter")]
    public static string Greet([ActivityTrigger] string name) => name;

    [Function(nameof(RunOrchestrator))]
    public static async Task<string> RunOrchestrator([OrchestrationTrigger] TaskOrchestrationContext context)
    {
        var a = await context.CallActivityAsync<string>(nameof(SayHello), "Tokyo");
        var b = await context.CallActivityAsync<string>("Greeter", "Seattle");
        var c = await context.CallActivityAsync<string>("Missing", "x");
        return a + b + c;
    }

    [Function("Start")]
    public static async Task Start([HttpTrigger] HttpRequestData req, [DurableClient] DurableTaskClient client)
    {
        await client.ScheduleNewOrchestrationInstanceAsync(nameof(RunOrchestrator));
    }
}
"#,
        ),
        (
            "function_app.py",
            r#"import azure.functions as func
import azure.durable_functions as df

myApp = df.DFApp(http_auth_level=func.AuthLevel.ANONYMOUS)


@myApp.route(route="orchestrators/{functionName}")
@myApp.durable_client_input(client_name="client")
async def http_start(req: func.HttpRequest, client):
    instance_id = await client.start_new("hello_orchestrator")
    return instance_id


@myApp.orchestration_trigger(context_name="context")
def hello_orchestrator(context):
    result1 = yield context.call_activity("hello", "Seattle")
    return [result1]


@myApp.activity_trigger(input_name="city")
def hello(city: str):
    return city
"#,
        ),
        (
            "index.js",
            r#"const { app } = require('@azure/functions');
const df = require('durable-functions');

df.app.orchestration('jsOrchestrator', function* (context) {
    const out = yield context.df.callActivity('jsHello', 'Tokyo');
    return out;
});

df.app.activity('jsHello', {
    handler: (input) => input,
});
"#,
        ),
    ]);
    let via = "durable-functions";
    assert!(
        linked(&e, "RunOrchestrator", "HelloOrchestration.SayHello", via),
        "{e:#?}"
    );
    // `[Function("Greeter")]` names the method `Greet`.
    assert!(
        linked(&e, "RunOrchestrator", "HelloOrchestration.Greet", via),
        "{e:#?}"
    );
    assert!(
        linked(
            &e,
            "HelloOrchestration.Start",
            "HelloOrchestration.RunOrchestrator",
            via
        ),
        "{e:#?}"
    );
    // Python: the activity is its function's name, not `input_name`.
    assert!(
        linked(&e, "http_start", "hello_orchestrator", via),
        "{e:#?}"
    );
    assert!(
        linked(&e, "hello_orchestrator", "function_app.hello", via),
        "{e:#?}"
    );
    assert_eq!(channel_count(&e, via), 6, "{e:#?}");
}

const SERVERLESS: &str = "service: orders
provider:
  name: aws
  runtime: python3.12
functions:
  process:
    handler: handler.process
    name: orders-process-fn
  notify:
    handler: handler.notify
";

const HANDLER: &str = "def process(event, context):
    return event


def notify(event, context):
    return event
";

#[test]
fn lambda_invoke_reaches_the_deployed_handler_by_logical_or_deployed_name() {
    let (e, entries) = run(&[
        ("serverless.yml", SERVERLESS),
        ("handler.py", HANDLER),
        (
            "caller.py",
            r#"import boto3

client = boto3.client('lambda')


def trigger(order):
    client.invoke(FunctionName='orders-process-fn', Payload=b'{}')


def ping():
    client.invoke(FunctionName='arn:aws:lambda:us-east-1:123:function:notify:live')


def dynamic(name):
    client.invoke(FunctionName=name)


def unknown():
    client.invoke(FunctionName='not-deployed-here')
"#,
        ),
        (
            "caller.ts",
            r#"import { LambdaClient, InvokeCommand } from '@aws-sdk/client-lambda';

const client = new LambdaClient({});

export async function kick() {
  await client.send(new InvokeCommand({ FunctionName: 'notify', Payload: undefined }));
}
"#,
        ),
        (
            "caller.go",
            r#"package main

import (
  "github.com/aws/aws-sdk-go/aws"
  "github.com/aws/aws-sdk-go/service/lambda"
)

func Kick(svc *lambda.Lambda) {
  svc.Invoke(&lambda.InvokeInput{FunctionName: aws.String("process")})
}
"#,
        ),
        (
            "Caller.java",
            r#"import software.amazon.awssdk.services.lambda.LambdaClient;
import software.amazon.awssdk.services.lambda.model.InvokeRequest;

class Caller {
  void kick(LambdaClient c) {
    InvokeRequest req = InvokeRequest.builder().functionName("notify").build();
    c.invoke(req);
  }
}
"#,
        ),
    ]);
    let via = "aws-lambda";
    assert!(
        linked(&e, "caller.trigger", "handler.process", via),
        "{e:#?}"
    );
    assert!(linked(&e, "caller.ping", "handler.notify", via), "{e:#?}");
    assert!(linked(&e, "kick", "handler.notify", via), "{e:#?}");
    assert!(linked(&e, "main.Kick", "handler.process", via), "{e:#?}");
    assert!(linked(&e, "Caller.kick", "handler.notify", via), "{e:#?}");
    assert_eq!(channel_count(&e, via), 5, "{e:#?}");
    // The deployed name roots the handler without a second entry node.
    assert_eq!(
        entries
            .iter()
            .filter(|n| n.contains("serverless::"))
            .count(),
        2,
        "{entries:#?}"
    );
}

#[test]
fn workers_rpc_follows_the_wrangler_binding() {
    let (e, _) = run(&[
        (
            "api/wrangler.jsonc",
            r#"{
  // api worker
  "name": "api",
  "main": "src/index.ts",
  "durable_objects": { "bindings": [ { "name": "ROOM", "class_name": "Room" } ] },
  "services": [ { "binding": "AUTH", "service": "auth" } ],
}
"#,
        ),
        (
            "auth/wrangler.toml",
            "name = \"auth\"\nmain = \"src/index.ts\"\n",
        ),
        (
            "auth/src/index.ts",
            r#"import { WorkerEntrypoint } from 'cloudflare:workers';

export default class AuthService extends WorkerEntrypoint {
  async verify(token: string) { return token.length > 0; }
}
"#,
        ),
        (
            "api/src/room.ts",
            r#"import { DurableObject } from 'cloudflare:workers';

export class Room extends DurableObject {
  async join(user: string) { return user; }
}

export class Lobby extends DurableObject {
  async join(user: string) { return user; }
}
"#,
        ),
        (
            "api/src/index.ts",
            r#"export default {
  async fetch(req: Request, env: Env) {
    const ok = await env.AUTH.verify('t');
    const stub = env.ROOM.get(env.ROOM.idFromName('a'));
    await stub.join('u');
    await env.KV.get('k');
    return new Response(String(ok));
  },
};
"#,
        ),
    ]);
    let via = "workers-rpc";
    assert!(linked(&e, "fetch", "Room.join", via), "{e:#?}");
    // `ROOM` is bound to `Room`, never to another class with `join`.
    assert!(!linked(&e, "fetch", "Lobby.join", via), "{e:#?}");
    // The service binding reaches the other worker's default export
    // (through the channel, or the import resolver when it binds first).
    assert!(
        e.iter()
            .any(|(s, d, _, _)| s.ends_with("fetch") && d.ends_with("AuthService.verify")),
        "{e:#?}"
    );
}

#[test]
fn workers_rpc_without_a_wrangler_config_links_nothing() {
    let (e, _) = run(&[
        (
            "src/room.ts",
            r#"import { DurableObject } from 'cloudflare:workers';

export class Room extends DurableObject {
  async join(user: string) { return user; }
}
"#,
        ),
        (
            "src/index.ts",
            r#"export default {
  async fetch(req: Request, env: Env) {
    const stub = env.ROOM.get(env.ROOM.idFromName('a'));
    await stub.join('u');
    return new Response('');
  },
};
"#,
        ),
    ]);
    assert_eq!(channel_count(&e, "workers-rpc"), 0, "{e:#?}");
}

/// Durable Functions' verbs are common words: written receiver-qualified
/// (`app.entity`), they never claim another library's `schema.Entity(…)`,
/// whose method options keep their own names.
#[test]
fn a_receiver_qualified_verb_does_not_claim_another_receiver() {
    let (edges, entries) = run(&[(
        "src/schema.ts",
        r#"import { schema } from "normalizr";
export const T = new schema.Entity("tables", {}, {
  processStrategy({ ...table }: any) { return helper(table); },
});
function helper(t: any) { return t; }
"#,
    )]);
    assert!(
        edges
            .iter()
            .any(|(s, d, _, _)| s == "processStrategy" && d == "helper"),
        "{edges:?}"
    );
    assert!(
        !edges
            .iter()
            .any(|(s, _, _, _)| s.starts_with("handler_at_")),
        "{edges:?}"
    );
    assert!(entries.is_empty(), "{entries:?}");
}
