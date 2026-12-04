//! Message-queue links (`cgg_lang::queues` + `frameworks::channels`): a
//! producer reaches the consumers of the same topic, queue, subject or
//! task, whatever library or language either side uses.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// `(caller qualified name, callee qualified name, via family)` for every
/// `channel` edge.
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

fn from(edges: &BTreeSet<(String, String, String)>, from: &str) -> usize {
    edges.iter().filter(|(s, _, _)| s.ends_with(from)).count()
}

#[test]
fn bullmq_queue_add_reaches_workers_and_nestjs_processors() {
    let e = channel_edges(&[(
        "jobs.ts",
        r#"import { Queue, Worker } from "bullmq";
import { Processor, Process, WorkerHost, InjectQueue } from "@nestjs/bullmq";

const EMAIL_QUEUE = "emails";
export const emails = new Queue(EMAIL_QUEUE);

export async function signup() {
  await emails.add("welcome", { to: "x" });
}

function resize(job: any) {
  return job;
}
const w1 = new Worker("emails", async (job) => job.data);
const w2 = new Worker("images", resize);

@Processor("reports")
export class ReportProcessor extends WorkerHost {
  async process(job: any) {
    return job;
  }
}

@Processor({ name: "audits" })
export class AuditProcessor {
  @Process("full")
  async full(job: any) {
    return job;
  }
  helper() {}
}

export class ReportService {
  constructor(
    @InjectQueue("reports") private reportQueue: any,
    @InjectQueue("audits") private auditQueue: any,
  ) {}
  async go() {
    await this.reportQueue.add("monthly", {});
    await this.auditQueue.add("full", {});
  }
  async later(other: any) {
    await other.add("x", {});
  }
}
"#,
    )]);
    assert!(has(&e, "signup", "handler_at_14", "bullmq"), "{e:#?}");
    assert!(
        has(&e, "ReportService.go", "ReportProcessor.process", "bullmq"),
        "{e:#?}"
    );
    assert!(
        has(&e, "ReportService.go", "AuditProcessor.full", "bullmq"),
        "{e:#?}"
    );
    assert!(
        !has(&e, "ReportService.go", "AuditProcessor.helper", "bullmq"),
        "{e:#?}"
    );
    // A queue no worker serves, and `add` on an unknown receiver.
    assert!(!e.iter().any(|(_, d, _)| d.ends_with("resize")), "{e:#?}");
    assert_eq!(from(&e, "later"), 0, "{e:#?}");
}

#[test]
fn kafka_java_producer_reaches_java_and_python_consumers() {
    let e = channel_edges(&[
        (
            "src/demo/OrderService.java",
            r#"package demo;

import org.springframework.kafka.core.KafkaTemplate;
import org.apache.kafka.clients.producer.ProducerRecord;

public class OrderService {
    private KafkaTemplate<String, String> kafkaTemplate;

    public void place() {
        kafkaTemplate.send("orders", "k", "v");
    }

    public void refund() {
        kafkaTemplate.send(new ProducerRecord<>("refunds", "v"));
    }

    public void audit() {
        kafkaTemplate.send("audit-log", "v");
    }
}
"#,
        ),
        (
            "src/demo/OrderListener.java",
            r#"package demo;

import org.springframework.kafka.annotation.KafkaListener;

public class OrderListener {
    @KafkaListener(id = "orders-group", topics = "orders", groupId = "g")
    public void onOrder(String m) {}

    @KafkaListener(topics = {"payments", "refunds"})
    public void onMoney(String m) {}
}
"#,
        ),
        (
            "worker/consume.py",
            r#"from confluent_kafka import Consumer


def poll_orders():
    c = Consumer({"group.id": "py"})
    c.subscribe(["orders"])
    while True:
        c.poll(1.0)
"#,
        ),
    ]);
    // The key is `topics`, not the listener's `id` or `groupId`.
    assert!(
        has(&e, "OrderService.place", "OrderListener.onOrder", "kafka"),
        "{e:#?}"
    );
    assert!(
        has(&e, "OrderService.place", "consume.poll_orders", "kafka"),
        "{e:#?}"
    );
    assert!(
        has(&e, "OrderService.refund", "OrderListener.onMoney", "kafka"),
        "{e:#?}"
    );
    // A topic with no consumer.
    assert_eq!(from(&e, "OrderService.audit"), 0, "{e:#?}");
}

#[test]
fn rabbitmq_producers_reach_listeners_across_libraries() {
    let e = channel_edges(&[
        (
            "src/mail/Mailer.java",
            r#"package mail;

import org.springframework.amqp.rabbit.core.RabbitTemplate;

public class Mailer {
    private RabbitTemplate rabbitTemplate;

    public void send() {
        rabbitTemplate.convertAndSend("mail.exchange", "mail.queue", "hi");
    }

    public void sms() {
        rabbitTemplate.convertAndSend("sms.queue", "hi");
    }
}
"#,
        ),
        (
            "src/mail/SmsReceiver.java",
            r#"package mail;

import org.springframework.amqp.rabbit.annotation.RabbitHandler;
import org.springframework.amqp.rabbit.annotation.RabbitListener;

@RabbitListener(queues = "sms.queue")
public class SmsReceiver {
    @RabbitHandler
    public void handle(String m) {}

    public void notAHandler() {}
}
"#,
        ),
        (
            "py/mail.py",
            r#"import pika


def on_mail(ch, method, props, body):
    return body


def setup():
    ch = pika.BlockingConnection().channel()
    ch.basic_consume(queue="mail.queue", on_message_callback=on_mail)
"#,
        ),
        (
            "js/tasks.js",
            r#"const amqp = require("amqplib");

async function handleTask(msg) {
  return msg;
}

async function consumer(ch) {
  await ch.consume("tasks", handleTask);
}

async function producer(ch) {
  ch.sendToQueue("tasks", Buffer.from("x"));
}
"#,
        ),
    ]);
    assert!(has(&e, "Mailer.send", "mail.on_mail", "amqp"), "{e:#?}");
    assert!(
        has(&e, "Mailer.sms", "SmsReceiver.handle", "amqp"),
        "{e:#?}"
    );
    assert!(
        !has(&e, "Mailer.sms", "SmsReceiver.notAHandler", "amqp"),
        "{e:#?}"
    );
    assert!(has(&e, "producer", "handleTask", "amqp"), "{e:#?}");
}

#[test]
fn ruby_bunny_and_sneakers() {
    let e = channel_edges(&[(
        "app/queues.rb",
        r#"require "bunny"
require "sneakers"

class Publisher
  def notify
    ch = Bunny.new.start.create_channel
    ch.default_exchange.publish("hi", routing_key: "jobs")
  end
end

class JobWorker
  include Sneakers::Worker
  from_queue "jobs"

  def work(msg)
    ack!
  end
end
"#,
    )]);
    assert!(
        has(&e, "Publisher::notify", "JobWorker::work", "amqp"),
        "{e:#?}"
    );
}

#[test]
fn jms_and_sqs_templates_reach_listeners() {
    let e = channel_edges(&[(
        "src/q/Audit.java",
        r#"package q;

import org.springframework.jms.annotation.JmsListener;
import org.springframework.jms.core.JmsTemplate;
import io.awspring.cloud.sqs.annotation.SqsListener;
import io.awspring.cloud.sqs.operations.SqsTemplate;

public class Audit {
    private JmsTemplate jmsTemplate;
    private SqsTemplate sqsTemplate;

    @JmsListener(destination = "audit")
    public void onAudit(String m) {}

    @SqsListener("uploads")
    public void onUpload(String m) {}

    public void produce() {
        jmsTemplate.convertAndSend("audit", "hi");
    }

    public void upload() {
        sqsTemplate.send("uploads", "hi");
    }
}
"#,
    )]);
    assert!(has(&e, "Audit.produce", "Audit.onAudit", "jms"), "{e:#?}");
    assert!(has(&e, "Audit.upload", "Audit.onUpload", "sqs"), "{e:#?}");
    assert!(!has(&e, "Audit.produce", "Audit.onUpload", "sqs"), "{e:#?}");
}

#[test]
fn nats_subjects_match_wildcards_and_constants() {
    let e = channel_edges(&[
        (
            "svc/main.go",
            r#"package main

import "github.com/nats-io/nats.go"

const OrdersSubject = "orders.created"

func onOrder(m *nats.Msg) {}

func listen(nc *nats.Conn) {
	nc.Subscribe("orders.*", onOrder)
	nc.QueueSubscribe("billing.>", "workers", func(m *nats.Msg) {
		_ = m
	})
}

func publish(nc *nats.Conn) {
	nc.Publish(OrdersSubject, nil)
	nc.Publish("billing.invoice.paid", nil)
	nc.Publish("orders.created.late", nil)
	nc.Publish("billing", nil)
}
"#,
        ),
        (
            "client/pub.py",
            r#"import nats


async def ship(nc):
    await nc.publish("orders.shipped", b"")
"#,
        ),
    ]);
    assert!(has(&e, "main.publish", "main.onOrder", "nats"), "{e:#?}");
    assert!(has(&e, "main.publish", "handler_at_11", "nats"), "{e:#?}");
    // Cross-language: a Python publisher, a Go subscriber.
    assert!(has(&e, "pub.ship", "main.onOrder", "nats"), "{e:#?}");
    // `orders.*` takes one token; `billing.>` needs one at least.
    assert_eq!(from(&e, "main.publish"), 2, "{e:#?}");
}

#[test]
fn temporal_and_rq_producers_reach_the_function_they_name() {
    let e = channel_edges(&[
        (
            "wf/greet.go",
            r#"package main

import (
	"context"

	"go.temporal.io/sdk/client"
	"go.temporal.io/sdk/worker"
	"go.temporal.io/sdk/workflow"
)

func Greet(ctx context.Context, name string) (string, error) { return name, nil }

func GreetingWorkflow(ctx workflow.Context, name string) (string, error) {
	var out string
	err := workflow.ExecuteActivity(ctx, Greet, name).Get(ctx, &out)
	return out, err
}

func run(c client.Client) {
	w := worker.New(c, "q", worker.Options{})
	w.RegisterWorkflow(GreetingWorkflow)
	w.RegisterActivity(Greet)
	c.ExecuteWorkflow(context.Background(), client.StartWorkflowOptions{}, GreetingWorkflow, "x")
}
"#,
        ),
        (
            "py/flows.py",
            r#"from temporalio import activity, workflow
from temporalio.client import Client


@activity.defn
async def compose_greeting(name: str) -> str:
    return name


@workflow.defn
class GreetingWorkflow:
    @workflow.run
    async def run(self, name: str) -> str:
        return await workflow.execute_activity(compose_greeting, name)


@workflow.defn
class OtherWorkflow:
    @workflow.run
    async def run(self) -> None:
        return None


async def main():
    client = await Client.connect("localhost:7233")
    await client.execute_workflow(GreetingWorkflow.run, "World", id="x", task_queue="q")
"#,
        ),
        (
            "py/jobs.py",
            r#"from rq import Queue


def make_report(n):
    return n


def schedule():
    q = Queue()
    q.enqueue(make_report, 3)
    q.enqueue("reports.make_report", 4)
"#,
        ),
    ]);
    assert!(
        has(&e, "main.GreetingWorkflow", "main.Greet", "temporal"),
        "{e:#?}"
    );
    assert!(
        has(&e, "main.run", "main.GreetingWorkflow", "temporal"),
        "{e:#?}"
    );
    assert!(
        has(
            &e,
            "GreetingWorkflow.run",
            "flows.compose_greeting",
            "temporal"
        ),
        "{e:#?}"
    );
    assert!(
        has(&e, "flows.main", "flows.GreetingWorkflow.run", "temporal"),
        "{e:#?}"
    );
    // `GreetingWorkflow.run` is not every workflow's `run`.
    assert!(
        !has(&e, "flows.main", "OtherWorkflow.run", "temporal"),
        "{e:#?}"
    );
    assert!(has(&e, "jobs.schedule", "jobs.make_report", "rq"), "{e:#?}");
}

#[test]
fn constants_declared_elsewhere_meet_by_name() {
    let e = channel_edges(&[
        (
            "src/t/Topics.java",
            r#"package t;

public final class Topics {
    public static final String ORDERS = computeName();
}
"#,
        ),
        (
            "src/t/Producer.java",
            r#"package t;

import org.springframework.kafka.core.KafkaTemplate;

public class Producer {
    private KafkaTemplate<String, String> kafkaTemplate;

    public void go() {
        kafkaTemplate.send(Topics.ORDERS, "v");
    }
}
"#,
        ),
        (
            "src/t/Consumer.java",
            r#"package t;

import org.springframework.kafka.annotation.KafkaListener;

public class Consumer {
    @KafkaListener(topics = Topics.ORDERS)
    public void onOrder(String m) {}
}
"#,
        ),
        (
            "web/send.ts",
            r#"import { Kafka } from "kafkajs";

const TOPIC = "clicks";

export async function track(producer: any) {
  await producer.send({ topic: TOPIC, messages: [] });
}

export async function consume(consumer: any) {
  await consumer.subscribe({ topics: ["clicks", "views"] });
}

export async function viaVariable(producer: any, topic: string) {
  await producer.send({ topic, messages: [] });
}
"#,
        ),
    ]);
    assert!(
        has(&e, "Producer.go", "Consumer.onOrder", "kafka"),
        "{e:#?}"
    );
    assert!(has(&e, "track", "consume", "kafka"), "{e:#?}");
    assert_eq!(from(&e, "viaVariable"), 0, "{e:#?}");
}

#[test]
fn a_key_with_too_many_consumers_links_nothing() {
    let mut files: Vec<(String, String)> = (0..6)
        .map(|i| {
            (
                format!("c{i}.js"),
                format!(
                    "const amqp = require(\"amqplib\");\nasync function handle{i}(m) {{ return m; }}\nasync function start{i}(ch) {{ await ch.consume(\"busy\", handle{i}); }}\n"
                ),
            )
        })
        .collect();
    files.push((
        "p.js".into(),
        "const amqp = require(\"amqplib\");\nasync function produce(ch) { ch.sendToQueue(\"busy\", Buffer.from(\"x\")); }\n"
            .into(),
    ));
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let e = channel_edges(&refs);
    assert_eq!(from(&e, "produce"), 0, "{e:#?}");
}

#[test]
fn no_import_evidence_no_link() {
    let e = channel_edges(&[(
        "plain.js",
        r#"async function handle(m) { return m; }
async function start(ch) { await ch.consume("tasks", handle); }
async function produce(ch) { ch.sendToQueue("tasks", "x"); }
"#,
    )]);
    assert!(e.is_empty(), "{e:#?}");
}
