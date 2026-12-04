//! STOMP / Spring messaging links (`frameworks::channels`): a client
//! sending to a destination reaches the `@MessageMapping` serving it,
//! with the application destination prefix the configuration sets.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// `(caller, callee, via family)` of every `channel` edge.
fn channel_edges(files: &[(&str, &str)]) -> BTreeSet<(String, String, String)> {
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
        .any(|(s, d, v)| s.ends_with(from) && d.ends_with(to) && v == "stomp")
}

const CONTROLLER: &str = r#"package app;

import org.springframework.messaging.handler.annotation.MessageMapping;
import org.springframework.messaging.handler.annotation.SendTo;
import org.springframework.messaging.simp.annotation.SubscribeMapping;
import org.springframework.stereotype.Controller;

@Controller
public class ChatController {
    @MessageMapping("/chat")
    @SendTo("/topic/messages")
    public String chat(String msg) { return msg; }

    @MessageMapping("messages")
    public String messages(String msg) { return msg; }

    @SubscribeMapping("/init")
    public String init() { return "x"; }
}
"#;

const CONFIG: &str = r#"package app;

import org.springframework.messaging.simp.config.MessageBrokerRegistry;

public class WsConfig {
    public void configureMessageBroker(MessageBrokerRegistry config) {
        config.enableSimpleBroker("/topic");
        config.setApplicationDestinationPrefixes("/app");
    }
}
"#;

#[test]
fn stomp_clients_in_three_languages_reach_message_mappings_through_the_prefix() {
    let e = channel_edges(&[
        ("src/main/java/app/ChatController.java", CONTROLLER),
        ("src/main/java/app/WsConfig.java", CONFIG),
        (
            "web/chat.ts",
            r#"import { Client } from "@stomp/stompjs";

const client = new Client({ brokerURL: "ws://localhost/ws" });

export function send(text: string) {
  client.publish({ body: text, destination: "/app/chat" });
}

export function listen() {
  client.subscribe("/topic/messages", (m) => m);
  client.subscribe("/app/init", (m) => m);
}

export function wrongPrefix(text: string) {
  client.publish({ destination: "/other/chat", body: text });
}
"#,
        ),
        (
            "web/legacy.js",
            r#"var stompClient = Stomp.over(new SockJS("/ws"));

function sendLegacy(text) {
  stompClient.send("/app/messages", {}, JSON.stringify({ text: text }));
}
"#,
        ),
        (
            "client/src/main/java/app/Bot.java",
            r#"package app;

import org.springframework.messaging.simp.stomp.StompSession;

public class Bot {
    public void say(StompSession session) {
        session.send("/app/chat", "hi");
    }
}
"#,
        ),
    ]);
    assert!(has(&e, "send", "ChatController.chat"), "{e:#?}");
    assert!(has(&e, "sendLegacy", "ChatController.messages"), "{e:#?}");
    assert!(has(&e, "Bot.say", "ChatController.chat"), "{e:#?}");
    // A subscription reaches only a `@SubscribeMapping`.
    assert!(has(&e, "listen", "ChatController.init"), "{e:#?}");
    // A broker topic and an unconfigured prefix reach nothing.
    assert!(
        !e.iter().any(|(s, _, _)| s.ends_with("wrongPrefix")),
        "{e:#?}"
    );
    assert_eq!(e.len(), 4, "{e:#?}");
}

#[test]
fn kotlin_server_with_no_configured_prefix_takes_any_one_leading_segment() {
    let e = channel_edges(&[
        (
            "server/Chat.kt",
            r#"package app

import org.springframework.messaging.handler.annotation.MessageMapping
import org.springframework.stereotype.Controller

@Controller
class Chat {
    @MessageMapping("/hello")
    fun hello(msg: String): String = msg
}
"#,
        ),
        (
            "web/a.js",
            r#"import { Client } from "@stomp/stompjs";
const c = new Client({});
export function hi() {
  c.publish({ destination: "/ws/hello", body: "x" });
}
export function deep() {
  c.publish({ destination: "/a/b/hello", body: "x" });
}
"#,
        ),
    ]);
    assert!(has(&e, "hi", "Chat.hello"), "{e:#?}");
    assert!(!e.iter().any(|(s, _, _)| s.ends_with("deep")), "{e:#?}");
}

#[test]
fn no_stomp_evidence_no_link() {
    // `send` with no STOMP import and no `stompClient` receiver.
    let e = channel_edges(&[
        ("src/ChatController.java", CONTROLLER),
        (
            "web/x.js",
            r#"export function send(ws) {
  ws.send("/app/chat");
}
"#,
        ),
    ]);
    assert!(e.is_empty(), "{e:#?}");
}
