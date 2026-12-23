//! ActionCable, Phoenix channel and LiveView links
//! (`frameworks::channels`): a client's `perform("speak")`,
//! `channel.push("new_msg")`, `phx-click="inc"` or `pushEvent("inc")`
//! reaches the channel action or `handle_in`/`handle_event` clause
//! serving it.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// `(caller, callee @ line, via family)` of every `channel` edge.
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
    let c = |id: &serde_json::Value| &g["callables"][id.as_str().unwrap()];
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["resolver"] == "channel")
        .map(|e| {
            let d = c(&e["dst"]);
            (
                c(&e["src"])["qualified_name"].as_str().unwrap().to_string(),
                format!(
                    "{}@{}",
                    d["qualified_name"].as_str().unwrap(),
                    d["start_line"]
                ),
                e["via"]["family"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

fn has(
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
fn actioncable_perform_reaches_the_subscribed_channels_action() {
    let e = channel_edges(&[
        ("Gemfile", "gem \"rails\"\n"),
        (
            "app/channels/chat_channel.rb",
            r#"class ChatChannel < ApplicationCable::Channel
  def subscribed
    stream_from "chat"
  end

  def speak(data)
    ActionCable.server.broadcast("chat", data)
  end

  def typing(data)
  end
end
"#,
        ),
        (
            "app/channels/notes_channel.rb",
            r#"class NotesChannel < ApplicationCable::Channel
  def speak(data)
  end

  def receive(data)
  end
end
"#,
        ),
        (
            "app/javascript/channels/chat_channel.js",
            r#"import consumer from "./consumer"

const chat = consumer.subscriptions.create({ channel: "ChatChannel", room: "x" }, {
  received(data) {},
  speak(message) {
    return this.perform("speak", { message })
  }
})

export function typing() {
  chat.perform("typing")
}

export function unknown() {
  chat.perform("shout")
}
"#,
        ),
        (
            "app/javascript/channels/notes.js",
            r#"import consumer from "./consumer"

export const notes = consumer.subscriptions.create("NotesChannel", {
  save() {
    this.perform("speak")
  }
})

export function write(text) {
  notes.send({ text })
}
"#,
        ),
    ]);
    assert!(
        has(&e, "speak", "ChatChannel::speak@6", "actioncable"),
        "{e:#?}"
    );
    assert!(
        has(&e, "typing", "ChatChannel::typing@10", "actioncable"),
        "{e:#?}"
    );
    assert!(
        has(&e, "save", "NotesChannel::speak@2", "actioncable"),
        "{e:#?}"
    );
    // `subscription.send` reaches the channel's `receive`.
    assert!(
        has(&e, "write", "NotesChannel::receive@5", "actioncable"),
        "{e:#?}"
    );
    // The channel named narrows `speak` to one class; an action no
    // channel declares links nothing.
    assert_eq!(e.len(), 4, "{e:#?}");
}

const ROOM_CHANNEL: &str = r#"defmodule AppWeb.RoomChannel do
  use Phoenix.Channel

  def join("room:" <> _id, _payload, socket) do
    {:ok, socket}
  end

  def handle_in("new_msg", %{"body" => body}, socket) do
    broadcast!(socket, "new_msg", %{body: body})
    {:noreply, socket}
  end

  def handle_in("typing", _payload, socket) do
    {:noreply, socket}
  end
end
"#;

#[test]
fn phoenix_push_reaches_handle_in_of_the_topics_channel() {
    let e = channel_edges(&[
        (
            "lib/app_web/channels/user_socket.ex",
            r#"defmodule AppWeb.UserSocket do
  use Phoenix.Socket

  channel "room:*", AppWeb.RoomChannel
  channel "game:*", AppWeb.GameChannel

  def connect(_params, socket, _info), do: {:ok, socket}
end
"#,
        ),
        ("lib/app_web/channels/room_channel.ex", ROOM_CHANNEL),
        (
            "lib/app_web/channels/game_channel.ex",
            r#"defmodule AppWeb.GameChannel do
  use Phoenix.Channel

  def handle_in("new_msg", _payload, socket) do
    {:noreply, socket}
  end
end
"#,
        ),
        (
            "assets/js/room.js",
            r#"import {Socket} from "phoenix"

let socket = new Socket("/socket", {params: {}})
let channel = socket.channel("room:lobby", {})

export function send(text) {
  channel.push("new_msg", {body: text})
}

export function typing() {
  channel.push("typing", {})
}

export function notAChannel(list) {
  list.push("typing")
}
"#,
        ),
    ]);
    assert!(
        has(&e, "send", "RoomChannel::handle_in@8", "phoenix-channel"),
        "{e:#?}"
    );
    assert!(
        has(&e, "typing", "RoomChannel::handle_in@13", "phoenix-channel"),
        "{e:#?}"
    );
    // `room:lobby` routes to RoomChannel only: GameChannel's `new_msg`
    // is not reached, and an array's `push` is no channel push.
    assert_eq!(e.len(), 2, "{e:#?}");
}

#[test]
fn liveview_bindings_and_hooks_reach_handle_event() {
    let e = channel_edges(&[
        (
            "lib/app_web/live/counter_live.ex",
            r#"defmodule AppWeb.CounterLive do
  use Phoenix.LiveView

  def mount(_params, _session, socket), do: {:ok, assign(socket, n: 0)}

  def render(assigns) do
    ~H"""
    <button phx-click="inc">+</button>
    <form phx-submit="save"><input name="x"/></form>
    <button phx-click={JS.push("reset")}>0</button>
    """
  end

  def handle_event("inc", _params, socket) do
    {:noreply, update(socket, :n, &(&1 + 1))}
  end

  def handle_event("save", params, socket) do
    {:noreply, socket}
  end

  def handle_event("reset", _p, socket), do: {:noreply, socket}
end
"#,
        ),
        (
            "lib/app_web/live/other_live.ex",
            r#"defmodule AppWeb.OtherLive do
  use Phoenix.LiveView

  def mount(_params, _session, socket), do: {:ok, socket}

  def handle_event("save", params, socket) do
    {:noreply, socket}
  end
end
"#,
        ),
        (
            "lib/app_web/live/other_live.html.heex",
            r#"<div>
  <button phx-click="save" phx-value-id={@id}>Save</button>
  <button phx-click="missing">?</button>
</div>
"#,
        ),
        (
            "assets/js/hooks.js",
            r#"let Hooks = {}
Hooks.Reset = {
  mounted() {
    this.el.addEventListener("click", e => {
      this.pushEvent("reset", {})
    })
  }
}
export default Hooks
"#,
        ),
    ]);
    assert!(
        has(
            &e,
            "CounterLive::render",
            "CounterLive::handle_event@14",
            "liveview"
        ),
        "{e:#?}"
    );
    // `save` in the view's own `~H` reaches its own clause, not
    // OtherLive's.
    assert!(
        has(
            &e,
            "CounterLive::render",
            "CounterLive::handle_event@18",
            "liveview"
        ),
        "{e:#?}"
    );
    assert!(
        has(
            &e,
            "CounterLive::render",
            "CounterLive::handle_event@22",
            "liveview"
        ),
        "{e:#?}"
    );
    assert!(
        !e.iter().any(
            |(s, d, _)| s.ends_with("CounterLive::render") && d.contains("OtherLive")
        ),
        "{e:#?}"
    );
    // The template beside `other_live.ex` reaches OtherLive's `save`.
    assert!(
        has(
            &e,
            "_render_template",
            "OtherLive::handle_event@6",
            "liveview"
        ),
        "{e:#?}"
    );
    assert!(
        !e.iter()
            .any(|(s, d, _)| s.ends_with("_render_template") && d.contains("CounterLive")),
        "{e:#?}"
    );
    // A hook's pushEvent reaches the one `reset` clause.
    assert!(
        has(
            &e,
            "handler_at_4",
            "CounterLive::handle_event@22",
            "liveview"
        ),
        "{e:#?}"
    );
}

/// A channel joined on a computed topic, held in a cast field and pushed
/// to through `?.`: the event reaches the one channel module handling it,
/// and none when two do. A topic's written start still chooses.
#[test]
fn a_push_on_a_computed_topic_needs_one_handler() {
    let e = channel_edges(&[
        (
            "lib/s.ex",
            r#"defmodule AppWeb.UserSocket do
  use Phoenix.Socket
  channel "room:*", AppWeb.RoomChannel
  channel "note:*", AppWeb.NoteChannel
end

defmodule AppWeb.RoomChannel do
  use Phoenix.Channel
  def handle_in("read", p, s), do: {:noreply, s}
  def handle_in("ping", p, s), do: {:noreply, s}
end

defmodule AppWeb.NoteChannel do
  use Phoenix.Channel
  def handle_in("ping", p, s), do: {:noreply, s}
end
"#,
        ),
        (
            "assets/a.ts",
            r#"import {Socket} from 'phoenix';
export class A {
  join(topic) { this.channel = this.socket.channel(topic, {}) as Channel; }
  read() { this.channel?.push('read', {}); }
  ping() { this.channel?.push('ping', {}); }
}
export function lit(socket, id) {
  const c = socket.channel(`note:${id}`, {});
  c.push('ping', {});
}
"#,
        ),
    ]);
    assert!(
        has(&e, "read", "RoomChannel::handle_in@9", "phoenix-channel"),
        "{e:#?}"
    );
    assert!(
        has(&e, "lit", "NoteChannel::handle_in@15", "phoenix-channel"),
        "{e:#?}"
    );
    assert_eq!(e.len(), 2, "{e:#?}");
}
