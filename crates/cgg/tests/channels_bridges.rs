//! Client ↔ server links of desktop and realtime bridges
//! (`frameworks::channels`, `cgg_lang::bridges`): Wails bindings, Socket.IO
//! clients in Java, Kotlin, Swift and Dart, and SignalR typed hubs and .NET
//! client handlers.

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
fn wails_frontend_reaches_bound_struct_methods() {
    let (e, entries) = run(&[
        (
            "main.go",
            r#"package main

import (
	"github.com/wailsapp/wails/v2"
	"github.com/wailsapp/wails/v2/pkg/options"
)

func main() {
	app := NewApp()
	err := wails.Run(&options.App{
		Title: "demo",
		Bind: []interface{}{
			app,
		},
	})
	_ = err
}
"#,
        ),
        (
            "app.go",
            r#"package main

type App struct{}

func NewApp() *App { return &App{} }

func (a *App) Greet(name string) string { return "Hi " + name }

func (a *App) helper() {}

type Unbound struct{}

func (u *Unbound) Greet(name string) string { return name }
"#,
        ),
        (
            "frontend/wailsjs/go/main/App.js",
            "export function Greet(arg1) {\n  return window['go']['main']['App']['Greet'](arg1);\n}\n",
        ),
        (
            "frontend/src/main.js",
            r#"import { Greet } from '../wailsjs/go/main/App';

export function greet(name) {
  return Greet(name);
}

export function direct() {
  return window.go.main.App.Greet('x');
}

export function hidden() {
  return window.go.main.App.helper();
}
"#,
        ),
    ]);
    let via = "wails";
    assert!(linked(&e, "greet", "main.App.Greet", via), "{e:#?}");
    assert!(linked(&e, "direct", "main.App.Greet", via), "{e:#?}");
    assert!(
        !e.iter()
            .any(|(_, d, v, _)| v == via && d.ends_with("Unbound.Greet")),
        "{e:#?}"
    );
    // Only exported methods are bound.
    assert!(
        !e.iter()
            .any(|(_, d, v, _)| v == via && d.ends_with("helper")),
        "{e:#?}"
    );
    assert!(
        entries.iter().any(|n| n.ends_with("wails::main.App.Greet")),
        "{entries:#?}"
    );
    assert!(
        !entries
            .iter()
            .any(|n| n.contains("wails::") && n.contains("helper"))
    );
}

#[test]
fn wails_without_the_wails_import_binds_nothing() {
    let (e, entries) = run(&[
        (
            "main.go",
            r#"package main

type options struct{ Bind []interface{} }

func main() {
	_ = options{Bind: []interface{}{&App{}}}
}

type App struct{}

func (a *App) Greet() {}
"#,
        ),
        (
            "web/main.js",
            "export function direct() {\n  return window.go.main.App.Greet('x');\n}\n",
        ),
    ]);
    assert_eq!(channel_count(&e, "wails"), 0, "{e:#?}");
    assert!(
        !entries.iter().any(|n| n.contains("wails::")),
        "{entries:#?}"
    );
}

#[test]
fn socket_io_clients_in_mobile_languages_reach_the_server_and_back() {
    let (e, _) = run(&[
        (
            "server/io.js",
            r#"const { Server } = require("socket.io");
const io = new Server(3000);
function onChat(msg) { return msg; }
io.on("connection", (socket) => {
  socket.on("chat", onChat);
});
function announce(socket) {
  socket.emit("news", 1);
}
"#,
        ),
        (
            "android/ChatClient.java",
            r#"import io.socket.client.IO;
import io.socket.client.Socket;

public class ChatClient {
    private Socket socket;

    public void send(String text) {
        socket.emit("chat", text);
    }

    public void listen() {
        socket.on("news", this::onNews);
    }

    private void onNews(Object... args) {}
}
"#,
        ),
        (
            "android/KChat.kt",
            r#"package x

import io.socket.client.Socket

class KChat(private val socket: Socket) {
    fun send(t: String) {
        socket.emit("chat", t)
    }

    fun listen() {
        socket.on("news") { args -> show(args) }
    }

    private fun show(a: Array<Any>) {}
}
"#,
        ),
        (
            "ios/SwiftChat.swift",
            r#"import SocketIO

class SwiftChat {
    let socket: SocketIOClient
    init(socket: SocketIOClient) { self.socket = socket }

    func send(_ t: String) {
        socket.emit("chat", t)
    }

    func listen() {
        socket.on("news") { data, ack in
            print(data)
        }
    }
}
"#,
        ),
        (
            "app/lib/chat.dart",
            r#"import 'package:socket_io_client/socket_io_client.dart' as IO;

class DartChat {
  final IO.Socket socket;
  DartChat(this.socket);

  void send(String t) {
    socket.emit('chat', t);
  }

  void listen() {
    socket.on('news', _onNews);
  }

  void _onNews(dynamic data) {}
}
"#,
        ),
        (
            "app/lib/other.dart",
            r#"class Bus {
  void emit(String e, dynamic d) {}
}

void fire(Bus b) {
  b.emit('chat', 1);
}
"#,
        ),
    ]);
    let via = "socket.io";
    for client in [
        "ChatClient.send",
        "x.KChat.send",
        "SwiftChat.send",
        "DartChat::send",
    ] {
        assert!(linked(&e, client, "onChat", via), "{client} {e:#?}");
    }
    // The server's `emit("news")` reaches every client's handler.
    assert!(linked(&e, "announce", "ChatClient.onNews", via), "{e:#?}");
    assert!(linked(&e, "announce", "x.KChat.listen", via), "{e:#?}");
    assert!(linked(&e, "announce", "DartChat::_onNews", via), "{e:#?}");
    assert!(
        e.iter().any(|(s, d, v, _)| v == via
            && s.ends_with("announce")
            && d.contains("SwiftChat")),
        "{e:#?}"
    );
    // An `emit` in a file without the client library is no Socket.IO call.
    assert!(
        !e.iter().any(|(s, _, v, _)| v == via && s.ends_with("fire")),
        "{e:#?}"
    );
}

#[test]
fn signalr_typed_hub_calls_reach_client_handlers() {
    let (e, entries) = run(&[
        (
            "Server/ChatHub.cs",
            r#"using Microsoft.AspNetCore.SignalR;

public interface IChatClient
{
    Task ReceiveMessage(string user, string message);
}

public class ChatHub : Hub<IChatClient>
{
    public async Task SendMessage(string user, string message)
    {
        await Clients.All.ReceiveMessage(user, message);
    }

    public Task Notify(string g) => Clients.Group(g).SendAsync("Alert", g);
}
"#,
        ),
        (
            "Desktop/ChatClient.cs",
            r#"using Microsoft.AspNetCore.SignalR.Client;

public class ChatClient
{
    public void Wire(HubConnection connection)
    {
        connection.On<string, string>("ReceiveMessage", OnReceive);
        connection.On<string>("Alert", (g) => Console.WriteLine(g));
    }

    private void OnReceive(string user, string message) { }
}
"#,
        ),
        (
            "web/chat.ts",
            r#"import * as signalR from "@microsoft/signalr";
const connection = new signalR.HubConnectionBuilder().withUrl("/chat").build();
function onReceive(user: string, message: string) { return user + message; }
connection.on("ReceiveMessage", onReceive);
"#,
        ),
        (
            "Other/Events.cs",
            r#"public class Bus
{
    public void On(string name, System.Action a) { }
    public void Wire() { On("ReceiveMessage", () => { }); }
}
"#,
        ),
    ]);
    let via = "signalr";
    assert!(
        linked(&e, "ChatHub.SendMessage", "ChatClient.OnReceive", via),
        "{e:#?}"
    );
    assert!(
        linked(&e, "ChatHub.SendMessage", "onReceive", via),
        "{e:#?}"
    );
    // The inline lambda's handler is the method registering it.
    assert!(
        linked(&e, "ChatHub.Notify", "ChatClient.Wire", via),
        "{e:#?}"
    );
    // `On` outside a SignalR client file serves nothing.
    assert!(
        !e.iter()
            .any(|(_, d, v, _)| v == via && d.starts_with("Bus")),
        "{e:#?}"
    );
    assert!(
        entries.iter().any(|n| n.contains("signalr-client::")),
        "{entries:#?}"
    );
}
