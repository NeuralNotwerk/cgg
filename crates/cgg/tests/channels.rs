//! Client ↔ server links (`frameworks::channels`): a client call of a
//! protocol reaches the server handler serving the same key, whatever
//! library or language either side uses.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// `(caller qualified name, callee qualified name, via)` for every
/// `channel` edge.
fn channel_edges(
    files: &[(&str, &str)],
    extra: &[&str],
) -> BTreeSet<(String, String, String)> {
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
        .args(extra)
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
        .filter(|e| e["resolver"] == "channel")
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["via"]["family"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

fn has(edges: &BTreeSet<(String, String, String)>, from: &str, to: &str) -> bool {
    edges
        .iter()
        .any(|(s, d, v)| s.ends_with(from) && d.ends_with(to) && v == "mcp")
}

const PY_SERVER: &str = r#"from fastmcp import FastMCP

mcp = FastMCP("demo")


@mcp.tool()
def add(a: int, b: int) -> int:
    return a + b


@mcp.tool(name="mult")
def multiply(a: int, b: int) -> int:
    return a * b


@mcp.resource("greeting://{name}")
def greeting(name: str) -> str:
    return name


@mcp.prompt()
def review(code: str) -> str:
    return code
"#;

#[test]
fn python_client_reaches_python_server_by_tool_resource_and_prompt() {
    let e = channel_edges(
        &[
            ("server.py", PY_SERVER),
            (
                "client.py",
                r#"from fastmcp import Client


async def run(client: Client):
    await client.call_tool("add", {"a": 1, "b": 2})
    await client.call_tool(name="mult", arguments={})
    await client.read_resource("greeting://bob")
    await client.get_prompt("review", {"code": "x"})


async def dynamic(client: Client, tool: str):
    await client.call_tool(tool, {})
"#,
            ),
        ],
        &[],
    );
    assert!(has(&e, "run", "add"), "{e:#?}");
    assert!(has(&e, "run", "multiply"), "{e:#?}");
    assert!(has(&e, "run", "greeting"), "{e:#?}");
    assert!(has(&e, "run", "review"), "{e:#?}");
    assert!(!e.iter().any(|(s, _, _)| s.ends_with("dynamic")), "{e:#?}");
}

#[test]
fn typescript_sdk_client_reaches_python_fastmcp_server() {
    let e = channel_edges(
        &[
            ("server/server.py", PY_SERVER),
            (
                "web/client.ts",
                r#"import { Client } from "@modelcontextprotocol/sdk/client/index.js";

export async function useTools(client: Client) {
  await client.callTool({ name: "add", arguments: { a: 1, b: 2 } });
  await client.readResource({ uri: "greeting://ann" });
}
"#,
            ),
        ],
        &[],
    );
    assert!(has(&e, "useTools", "add"), "{e:#?}");
    assert!(has(&e, "useTools", "greeting"), "{e:#?}");
}

#[test]
fn go_and_java_clients_reach_typescript_and_csharp_servers() {
    let e = channel_edges(
        &[
            (
                "ts/server.ts",
                r#"import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";

const server = new McpServer({ name: "s", version: "1" });

export function echoTool(args: any) {
  return args;
}

server.registerTool("echo", { description: "Echo" }, echoTool);
"#,
            ),
            (
                "cs/Tools.cs",
                r#"using ModelContextProtocol.Server;

[McpServerToolType]
public static class Tools
{
    [McpServerTool(Name = "lookup")]
    public static string Lookup(string q) => q;
}
"#,
            ),
            (
                "go/client.go",
                r#"package main

import (
	"context"

	"github.com/mark3labs/mcp-go/client"
	"github.com/mark3labs/mcp-go/mcp"
)

func callEcho(ctx context.Context, c *client.Client) {
	req := mcp.CallToolRequest{}
	req.Params.Name = "echo"
	c.CallTool(ctx, req)
}
"#,
            ),
            (
                "java/Caller.java",
                r#"import io.modelcontextprotocol.client.McpSyncClient;
import io.modelcontextprotocol.spec.McpSchema.CallToolRequest;
import java.util.Map;

class Caller {
    void lookup(McpSyncClient client) {
        client.callTool(new CallToolRequest("lookup", Map.of("q", "x")));
    }
}
"#,
            ),
        ],
        &[],
    );
    assert!(has(&e, "callEcho", "echoTool"), "{e:#?}");
    assert!(has(&e, "Caller.lookup", "Tools.Lookup"), "{e:#?}");
}

#[test]
fn rust_rmcp_client_reaches_rmcp_server_tool() {
    let e = channel_edges(
        &[
            (
                "src/server.rs",
                r#"use rmcp::tool;

pub struct Calc;

impl Calc {
    #[tool(description = "Sum")]
    pub fn sum(&self, a: i32, b: i32) -> i32 {
        a + b
    }
}
"#,
            ),
            (
                "src/client.rs",
                r#"use rmcp::model::CallToolRequestParam;

pub async fn run(client: &rmcp::service::RunningService) {
    let _ = client
        .call_tool(CallToolRequestParam { name: "sum".into(), arguments: None })
        .await;
}
"#,
            ),
        ],
        &[],
    );
    assert!(has(&e, "run", "sum"), "{e:#?}");
}

#[test]
fn unnamed_keys_reach_low_level_dispatchers_and_unknown_keys_nothing() {
    let e = channel_edges(
        &[
            (
                "server.py",
                r#"from mcp.server.lowlevel import Server

server = Server("low")


@server.call_tool()
async def handle_call_tool(name: str, arguments: dict):
    return []
"#,
            ),
            (
                "client.py",
                r#"from mcp import ClientSession


async def go(session: ClientSession):
    await session.call_tool("fetch", {})
    await session.get_prompt("nothing", {})
"#,
            ),
        ],
        &[],
    );
    assert!(has(&e, "go", "handle_call_tool"), "{e:#?}");
    assert_eq!(e.len(), 1, "{e:#?}");
}

#[test]
fn no_client_evidence_no_link() {
    // `call_tool` in a file importing no MCP client library is someone
    // else's method.
    let e = channel_edges(
        &[
            ("server.py", PY_SERVER),
            (
                "other.py",
                r#"def run(agent):
    agent.call_tool("add", {})
"#,
            ),
        ],
        &[],
    );
    assert!(e.is_empty(), "{e:#?}");
}

#[test]
fn links_need_entry_detection() {
    let e = channel_edges(
        &[
            ("server.py", PY_SERVER),
            (
                "client.py",
                r#"from fastmcp import Client


async def run(client: Client):
    await client.call_tool("add", {})
"#,
            ),
        ],
        &["--no-entry-nodes"],
    );
    assert!(e.is_empty(), "{e:#?}");
}

fn has_via(
    edges: &BTreeSet<(String, String, String)>,
    from: &str,
    to: &str,
    via: &str,
) -> bool {
    edges
        .iter()
        .any(|(s, d, v)| s.ends_with(from) && d.ends_with(to) && v == via)
}

#[test]
fn electron_renderer_and_preload_reach_main_and_main_reaches_renderer() {
    let e = channel_edges(
        &[
            (
                "main.js",
                r#"const { app, ipcMain, BrowserWindow } = require("electron");

function saveFile(event, data) {
  return data;
}

function onLog(event, line) {
  console.log(line);
}

ipcMain.handle("save-file", saveFile);
ipcMain.on("log", onLog);

function report(win) {
  win.webContents.send("progress", 50);
}
"#,
            ),
            (
                "preload.js",
                r#"const { contextBridge, ipcRenderer } = require("electron");

function onProgress(event, value) {
  document.title = String(value);
}

ipcRenderer.on("progress", onProgress);

function log(line) {
  ipcRenderer.send("log", line);
}
"#,
            ),
            (
                "src/renderer.ts",
                r#"export async function save(data: string) {
  return window.electron?.ipcRenderer.invoke("save-file", data);
}

export async function other(channel: string) {
  return window.electron.ipcRenderer.invoke(channel);
}
"#,
            ),
        ],
        &[],
    );
    assert!(has_via(&e, "save", "saveFile", "electron-ipc"), "{e:#?}");
    assert!(has_via(&e, "log", "onLog", "electron-ipc"), "{e:#?}");
    assert!(
        has_via(&e, "report", "onProgress", "electron-ipc"),
        "{e:#?}"
    );
    assert_eq!(e.len(), 3, "{e:#?}");
}

#[test]
fn tauri_frontend_invoke_reaches_rust_command() {
    let e = channel_edges(
        &[
            (
                "src-tauri/src/main.rs",
                r#"use tauri::Manager;

#[tauri::command]
fn greet(name: &str) -> String {
    format!("Hello, {name}")
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![greet])
        .run(tauri::generate_context!())
        .expect("run");
}
"#,
            ),
            (
                "src/main.ts",
                r#"import { invoke } from "@tauri-apps/api/core";

export async function hello() {
  return invoke("greet", { name: "Ann" });
}
"#,
            ),
        ],
        &[],
    );
    assert!(has_via(&e, "hello", "greet", "tauri"), "{e:#?}");
    assert_eq!(e.len(), 1, "{e:#?}");
}

#[test]
fn socketio_emits_reach_the_other_side_in_both_directions_and_languages() {
    let e = channel_edges(
        &[
            (
                "server/io.js",
                r#"const { Server } = require("socket.io");

const io = new Server(3000);

function onChat(msg) {
  return msg;
}

io.on("connection", (socket) => {
  socket.on("chat", onChat);
  socket.on("typing", () => {
    socket.broadcast.emit("typing");
  });
});

function welcome(socket) {
  socket.emit("welcome", { hi: 1 });
}
"#,
            ),
            (
                "web/client.ts",
                r#"import { io } from "socket.io-client";

const socket = io();

export function send(text: string) {
  socket.emit("chat", text);
}

function onWelcome(data: unknown) {
  return data;
}

socket.on("welcome", onWelcome);
"#,
            ),
            (
                "py/app.py",
                r#"from flask_socketio import SocketIO, emit

socketio = SocketIO()


@socketio.on("ping_me")
def handle_ping(data):
    emit("welcome", data)
"#,
            ),
            (
                "web/pinger.ts",
                r#"import { io } from "socket.io-client";

export function ping() {
  io().emit("ping_me", 1);
}
"#,
            ),
        ],
        &[],
    );
    assert!(has_via(&e, "send", "onChat", "socket.io"), "{e:#?}");
    assert!(has_via(&e, "welcome", "onWelcome", "socket.io"), "{e:#?}");
    assert!(has_via(&e, "ping", "handle_ping", "socket.io"), "{e:#?}");
    assert!(
        has_via(&e, "handle_ping", "onWelcome", "socket.io"),
        "{e:#?}"
    );
    // A server's own emit never reaches a server handler.
    assert!(
        !e.iter()
            .any(|(s, d, _)| s.ends_with("welcome") && d.ends_with("onChat")),
        "{e:#?}"
    );
}

#[test]
fn signalr_clients_invoke_hub_methods_and_hubs_reach_client_handlers() {
    let e = channel_edges(
        &[
            (
                "Server/ChatHub.cs",
                r#"using Microsoft.AspNetCore.SignalR;

public class ChatHub : Hub
{
    public const string ReceiveEvent = "ReceiveMessage";

    public async Task SendMessage(string user, string message)
    {
        await Clients.All.SendAsync(ReceiveEvent, user, message);
    }
}
"#,
            ),
            (
                "Desktop/ChatClient.cs",
                r#"using Microsoft.AspNetCore.SignalR.Client;

public class ChatClient
{
    public async Task Say(HubConnection connection)
    {
        await connection.InvokeAsync("SendMessage", "me", "hi");
    }
}
"#,
            ),
            (
                "web/chat.ts",
                r#"import * as signalR from "@microsoft/signalr";

const connection = new signalR.HubConnectionBuilder().withUrl("/chat").build();

function onReceive(user: string, message: string) {
  return user + message;
}

connection.on("ReceiveMessage", onReceive);

export async function post(text: string) {
  await connection.invoke("SendMessage", "web", text);
}
"#,
            ),
        ],
        &[],
    );
    assert!(
        has_via(&e, "Say", "ChatHub.SendMessage", "signalr"),
        "{e:#?}"
    );
    assert!(
        has_via(&e, "post", "ChatHub.SendMessage", "signalr"),
        "{e:#?}"
    );
    assert!(
        has_via(&e, "ChatHub.SendMessage", "onReceive", "signalr"),
        "{e:#?}"
    );
    assert_eq!(e.len(), 3, "{e:#?}");
}

#[test]
fn celery_producers_reach_tasks_by_function_and_by_task_name() {
    let e = channel_edges(
        &[
            (
                "proj/tasks.py",
                r#"from celery import Celery, shared_task

app = Celery("proj")


@shared_task
def send_email(to):
    return to


@app.task(name="reports.build")
def build_report(rid):
    return rid
"#,
            ),
            (
                "proj/views.py",
                r#"from proj.tasks import send_email
from proj import tasks


def signup(user):
    send_email.delay(user)
    tasks.build_report.apply_async(args=[1])


def later(app):
    app.send_task("reports.build", args=[2])


def unrelated(timer):
    timer.delay(5)
"#,
            ),
        ],
        &[],
    );
    assert!(has_via(&e, "signup", "send_email", "celery"), "{e:#?}");
    assert!(has_via(&e, "signup", "build_report", "celery"), "{e:#?}");
    assert!(has_via(&e, "later", "build_report", "celery"), "{e:#?}");
    assert_eq!(e.len(), 3, "{e:#?}");
}

#[test]
fn active_job_and_sidekiq_producers_reach_perform() {
    let e = channel_edges(
        &[
            (
                "app/jobs/welcome_job.rb",
                r#"module Mailers
  class WelcomeJob < ApplicationJob
    def perform(user)
      user
    end
  end
end
"#,
            ),
            (
                "app/workers/sync_worker.rb",
                r#"require "sidekiq"

class SyncWorker
  include Sidekiq::Job

  def perform(id)
    id
  end
end
"#,
            ),
            (
                "app/services/signup.rb",
                r#"class Signup
  def run(user)
    Mailers::WelcomeJob.set(wait: 1).perform_later(user)
    SyncWorker.perform_async(user.id)
  end
end
"#,
            ),
        ],
        &[],
    );
    assert!(
        has_via(&e, "Signup::run", "WelcomeJob::perform", "background-job"),
        "{e:#?}"
    );
    assert!(
        has_via(&e, "Signup::run", "SyncWorker::perform", "background-job"),
        "{e:#?}"
    );
    assert_eq!(e.len(), 2, "{e:#?}");
}
