//! In-process event links (`frameworks::channels`): an emit, signal
//! send, published event or mediator request reaches the in-tree
//! handlers registered for it.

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
fn node_emits_reach_on_handlers_of_the_same_emitter_only() {
    let e = channel_edges(&[
        (
            "src/bus.ts",
            r#"import { EventEmitter } from "events";

export const bus = new EventEmitter();

function onSaved(id: string) {
  return id;
}

function onError(err: Error) {
  return err;
}

bus.on("saved", onSaved);
bus.on("error", onError);
"#,
        ),
        (
            "src/store.ts",
            r#"import { bus } from "./bus";

export function save(id: string) {
  bus.emit("saved", id);
}
"#,
        ),
        (
            "src/job.js",
            r#"const EventEmitter = require("events");

class Job extends EventEmitter {
  run() {
    this.emit("done", 1);
  }
}

function onDone(n) {
  return n;
}

const job = new Job();
job.on("done", onDone);
module.exports = { Job };
"#,
        ),
        (
            "src/worker.js",
            r#"const EventEmitter = require("events");

class Worker extends EventEmitter {
  start() {
    this.emit("saved", 2);
  }
}

function onFinished() {}

const w = new Worker();
w.on("finished", onFinished);
module.exports = { Worker };
"#,
        ),
        (
            "src/other.js",
            r#"const EventEmitter = require("events");

const unrelated = new EventEmitter();

function otherDone() {}

unrelated.on("done", otherDone);
"#,
        ),
        (
            "src/vue.js",
            r#"export default {
  methods: {
    close() {
      this.$emit("saved");
    },
  },
};
"#,
        ),
    ]);
    // Through the imported shared emitter.
    assert!(has(&e, "save", "onSaved", "event-emitter"), "{e:#?}");
    // `this.emit` in a class reaches the `on` of its own file.
    assert!(has(&e, "Job.run", "onDone", "event-emitter"), "{e:#?}");
    // Another file's emitter with the same event name, no shared
    // receiver and no import: nothing (`unrelated.on("done")`,
    // `Worker`'s `saved`, Vue's `$emit`).
    assert!(
        !e.iter().any(|(_, d, _)| d.ends_with("otherDone")),
        "{e:#?}"
    );
    assert!(
        !e.iter().any(|(s, _, _)| s.ends_with("Worker.start")),
        "{e:#?}"
    );
    assert!(!e.iter().any(|(s, _, _)| s.ends_with("close")), "{e:#?}");
    // Nothing in the tree emits `error`.
    assert!(!e.iter().any(|(_, d, _)| d.ends_with("onError")), "{e:#?}");
    assert_eq!(e.len(), 2, "{e:#?}");
}

#[test]
fn host_events_and_test_doubles_reach_only_their_own_file() {
    let e = channel_edges(&[
        (
            "src/runner.ts",
            r#"import { spawn } from "child_process";
import { once } from "events";

export function run(cmd: string) {
  const child = spawn(cmd);
  child.on("exit", function onExit(code) {
    return code;
  });
  child.on("progress", function onProgress(p) {
    return p;
  });
}
"#,
        ),
        (
            "test/runner.test.ts",
            r#"import { run } from "../src/runner";

export function fakeExit(child: any) {
  child.emit("exit", 1);
  child.emit("progress", 50);
}
"#,
        ),
        (
            "test/a.test.ts",
            r#"import { EventEmitter } from "events";
const center = new EventEmitter();
center.on("tick", function onTickA() {});
"#,
        ),
        (
            "test/b.test.ts",
            r#"import { EventEmitter } from "events";
const center = new EventEmitter();
export function fire() {
  center.emit("tick");
}
"#,
        ),
    ]);
    // A test double's `exit` (a host event) reaches nothing in another
    // file; its custom `progress` reaches the module the test imports.
    assert!(!e.iter().any(|(_, d, _)| d.ends_with("onExit")), "{e:#?}");
    assert!(has(&e, "fakeExit", "onProgress", "event-emitter"), "{e:#?}");
    // Two tests sharing an emitter name share no emitter.
    assert!(!e.iter().any(|(_, d, _)| d.ends_with("onTickA")), "{e:#?}");
    assert_eq!(e.len(), 1, "{e:#?}");
}

#[test]
fn an_event_with_more_handlers_than_the_cap_links_nothing() {
    let mut on = String::from(
        "import { EventEmitter } from \"events\";\nexport const bus = new EventEmitter();\n",
    );
    for i in 0..6 {
        on.push_str(&format!("function h{i}() {{}}\nbus.on(\"tick\", h{i});\n"));
    }
    let e = channel_edges(&[
        ("bus.ts", on.as_str()),
        (
            "tick.ts",
            "import { bus } from \"./bus\";\nexport function tick() {\n  bus.emit(\"tick\");\n}\n",
        ),
    ]);
    assert!(e.is_empty(), "{e:#?}");
}

#[test]
fn django_signal_sends_reach_receivers_and_connected_handlers() {
    let e = channel_edges(&[
        (
            "shop/signals.py",
            r#"from django.dispatch import Signal

order_placed = Signal()
order_cancelled = Signal()
"#,
        ),
        (
            "shop/handlers.py",
            r#"from django.db.models.signals import post_save
from django.dispatch import receiver

from .signals import order_placed, order_cancelled


@receiver(order_placed)
def email_customer(sender, **kwargs):
    pass


@receiver([order_placed, order_cancelled], sender=None)
def audit(sender, **kwargs):
    pass


@receiver(post_save)
def on_save(sender, **kwargs):
    pass


def refund(sender, **kwargs):
    pass


order_cancelled.connect(refund)
"#,
        ),
        (
            "shop/views.py",
            r#"from .signals import order_placed, order_cancelled


def checkout(request):
    order_placed.send(sender=None, order=1)


def cancel(request):
    order_cancelled.send_robust(sender=None)


def other(sock):
    sock.send(b"x")
"#,
        ),
    ]);
    assert!(
        has(&e, "checkout", "email_customer", "django-signal"),
        "{e:#?}"
    );
    assert!(has(&e, "checkout", "audit", "django-signal"), "{e:#?}");
    assert!(has(&e, "cancel", "audit", "django-signal"), "{e:#?}");
    assert!(has(&e, "cancel", "refund", "django-signal"), "{e:#?}");
    // `post_save` is sent by Django, not the tree.
    assert!(!e.iter().any(|(_, d, _)| d.ends_with("on_save")), "{e:#?}");
    assert_eq!(e.len(), 4, "{e:#?}");
}

#[test]
fn published_events_reach_listeners_by_type_in_java_kotlin_and_csharp() {
    let e = channel_edges(&[
        (
            "src/main/java/app/Orders.java",
            r#"package app;

import org.springframework.context.ApplicationEventPublisher;
import org.springframework.context.event.EventListener;
import org.springframework.transaction.event.TransactionalEventListener;

public class Orders {
    private final ApplicationEventPublisher publisher;

    Orders(ApplicationEventPublisher p) { publisher = p; }

    public void place() {
        publisher.publishEvent(new OrderPlaced("x"));
    }

    public void ship(OrderShipped event) {
        publisher.publishEvent(event);
    }

    @EventListener
    public void onPlaced(OrderPlaced e) { }

    @TransactionalEventListener(OrderShipped.class)
    public void onShipped() { }

    @EventListener(condition = "e.ok")
    public void onOther(Other e) { }
}
"#,
        ),
        (
            "src/main/kotlin/app/Mailer.kt",
            r#"package app

import org.springframework.context.ApplicationEventPublisher
import org.springframework.context.event.EventListener

class Mailer(private val publisher: ApplicationEventPublisher) {
    fun resend() {
        publisher.publishEvent(OrderPlaced("y"))
    }

    @EventListener
    fun mail(e: OrderPlaced) { }
}
"#,
        ),
        (
            "src/main/java/app/Bus.java",
            r#"package app;

import com.google.common.eventbus.EventBus;
import com.google.common.eventbus.Subscribe;

public class Bus {
    private final EventBus bus = new EventBus();

    public void fire() {
        bus.post(new Tick());
    }

    @Subscribe
    public void onTick(Tick t) { }
}
"#,
        ),
        (
            "Handlers/Ping.cs",
            r#"using MediatR;

public class PingHandler : IRequestHandler<Ping, string>
{
    public Task<string> Handle(Ping request, CancellationToken ct) => Task.FromResult("pong");
}

public class ShippedHandler : INotificationHandler<Shipped>
{
    public Task Handle(Shipped n, CancellationToken ct) => Task.CompletedTask;
}

public class Api
{
    private readonly IMediator _mediator;

    public async Task<string> Run()
    {
        await _mediator.Publish(new Shipped());
        return await _mediator.Send(new Ping());
    }
}
"#,
        ),
    ]);
    assert!(
        has(&e, "Orders.place", "Orders.onPlaced", "spring-event"),
        "{e:#?}"
    );
    assert!(
        has(&e, "Orders.place", "Mailer.mail", "spring-event"),
        "{e:#?}"
    );
    assert!(
        has(&e, "Orders.ship", "Orders.onShipped", "spring-event"),
        "{e:#?}"
    );
    assert!(
        has(&e, "Mailer.resend", "Orders.onPlaced", "spring-event"),
        "{e:#?}"
    );
    assert!(has(&e, "Bus.fire", "Bus.onTick", "eventbus"), "{e:#?}");
    assert!(has(&e, "Run", "PingHandler.Handle", "mediatr"), "{e:#?}");
    assert!(has(&e, "Run", "ShippedHandler.Handle", "mediatr"), "{e:#?}");
    assert!(!e.iter().any(|(_, d, _)| d.ends_with("onOther")), "{e:#?}");
}

#[test]
fn one_files_emitters_stay_apart_and_handler_copies_narrow() {
    let e = channel_edges(&[
        (
            "src/two.js",
            r#"const EventEmitter = require("events");

const a = new EventEmitter();
const b = new EventEmitter();

function onA() {}
function onB() {}

a.on("tick", onA);
b.on("tick", onB);

function fire() {
  a.emit("tick");
}
module.exports = { fire };
"#,
        ),
        (
            "samples/Pings/PingHandler.cs",
            r#"using MediatR;

public class PingHandler : IRequestHandler<Ping, string>
{
    public Task<string> Handle(Ping request, CancellationToken ct) => Task.FromResult("a");
}
"#,
        ),
        (
            "app/Pings/PingHandler.cs",
            r#"using MediatR;

public class PingHandler : IRequestHandler<Ping, string>
{
    public Task<string> Handle(Ping request, CancellationToken ct) => Task.FromResult("b");
}
"#,
        ),
        (
            "app/Api.cs",
            r#"using MediatR;

public class Api
{
    private readonly IMediator _mediator;

    public Task<string> Run() => _mediator.Send(new Ping());
}
"#,
        ),
    ]);
    // `a.emit` reaches `a.on`, never `b.on` of the same file.
    assert!(has(&e, "fire", "onA", "event-emitter"), "{e:#?}");
    assert!(!e.iter().any(|(_, d, _)| d.ends_with("onB")), "{e:#?}");
    // Two copies of one handler class: the caller's nearest only.
    let pings: Vec<_> = e
        .iter()
        .filter(|(s, _, _)| s.ends_with("Api.Run"))
        .collect();
    assert_eq!(pings.len(), 1, "{e:#?}");
}

#[test]
fn a_test_doubles_host_event_stays_in_its_own_test_case() {
    let e = channel_edges(&[(
        "tests/stream.test.js",
        r#"const { EventEmitter } = require("events");

test("first", () => {
  const call = new EventEmitter();
  call.on("end", () => {
    first();
  });
  call.emit("end");
});

test("second", () => {
  const call = new EventEmitter();
  call.emit("end");
});

function first() {}
"#,
    )]);
    // The first case's emit reaches its own `on`; the second's, with
    // no listener of its own, reaches nothing.
    let from_first = e
        .iter()
        .filter(|(s, _, v)| v == "event-emitter" && s.contains("handler_at_3"))
        .count();
    assert_eq!(from_first, 1, "{e:#?}");
    assert_eq!(e.len(), 1, "{e:#?}");
}
