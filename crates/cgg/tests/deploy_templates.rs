//! Lambda handlers named in deployment templates (SAM, CloudFormation,
//! `serverless.yml`) are entries, of the kind their event source gives.

use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

/// (mermaid graph, stderr) with the coverage table.
fn run(dir: &Path, extra: &[&str]) -> (String, String) {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg("--framework-coverage")
        .args(extra)
        .arg(dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    (
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

#[test]
fn serverless_handlers_take_the_kind_of_their_events() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "serverless.yml",
        "service: s\nprovider:\n  name: aws\n  runtime: nodejs20.x\nfunctions:\n\
         \x20 producer:\n    handler: handler.producer\n    events:\n      - httpApi:\n          path: /jobs\n\
         \x20 worker:\n    handler: handler.worker\n    events:\n      - sqs:\n          arn: !GetAtt Q.Arn\n\
         \x20 tick:\n    handler: jobs/cron.tick\n    events:\n      - schedule: rate(1 minute)\n\
         \x20 remove:\n    handler: todos/delete.delete\n    events:\n      - httpApi: DELETE /todos/{id}\n",
    );
    write(
        tmp.path(),
        "handler.js",
        "export const producer = async () => send();\nexport const worker = async () => 1;\nfunction send() {}\n",
    );
    write(
        tmp.path(),
        "jobs/cron.js",
        "export function tick() { return 1; }\n",
    );
    write(
        tmp.path(),
        "todos/delete.js",
        "const del = async () => 1;\nexport { del as delete };\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    for entry in [
        "network::serverless::producer",
        "queue::serverless::worker",
        "schedule::serverless::tick",
        "network::serverless::remove",
    ] {
        assert!(g.contains(entry), "{entry} missing:\n{g}");
    }
}

#[test]
fn sam_handlers_resolve_through_code_uri_in_every_runtime() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "template.yaml",
        "AWSTemplateFormatVersion: '2010-09-09'\nTransform: AWS::Serverless-2016-10-31\n\
         Globals:\n  Function:\n    Runtime: python3.12\n    CodeUri: src/\n\
         Resources:\n  Api:\n    Type: AWS::Serverless::Function\n    Properties:\n      Handler: app.lambda_main\n\
         \x20     Events:\n        Get:\n          Type: HttpApi\n\
         \x20 Consumer:\n    Type: AWS::Serverless::Function\n    Properties:\n      CodeUri: java/\n\
         \x20     Runtime: java21\n      Handler: com.example.OrderConsumer::handleRequest\n\
         \x20     Events:\n        Q:\n          Type: SQS\n",
    );
    write(
        tmp.path(),
        "src/app.py",
        "def lambda_main(event, context):\n    return 1\n",
    );
    write(
        tmp.path(),
        "java/src/main/java/com/example/OrderConsumer.java",
        "package com.example;\npublic class OrderConsumer {\n  public String handleRequest(Object e, Object c) { return \"\"; }\n}\n",
    );
    let (g, _) = run(tmp.path(), &[]);
    assert!(g.contains("network::aws-sam::Api"), "{g}");
    assert!(g.contains("queue::aws-sam::Consumer"), "{g}");
}

#[test]
fn ordinary_yaml_and_missing_handlers_mint_nothing_and_the_gap_is_named() {
    let tmp = TempDir::new().unwrap();
    // A `handler:` key in a file that is not a deployment template.
    write(tmp.path(), "config.yml", "routes:\n  - handler: app.main\n");
    write(tmp.path(), "app.py", "def main():\n    return 1\n");
    // A template naming code that is not in the tree.
    write(
        tmp.path(),
        "infra/template.yaml",
        "Resources:\n  Fn:\n    Type: AWS::Lambda::Function\n    Properties:\n      Runtime: nodejs20.x\n      Handler: dist/index.handler\n",
    );
    let (g, err) = run(tmp.path(), &[]);
    assert!(!g.contains("aws-cloudformation::"), "{g}");
    assert!(!g.contains("app.main ⟨framework"), "{g}");
    assert!(
        err.contains("dist/index.handler"),
        "the unmatched handler is named:\n{err}"
    );
}

#[test]
fn no_entry_nodes_reads_no_template() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "serverless.yml",
        "functions:\n  f:\n    handler: h.f\n",
    );
    write(tmp.path(), "h.js", "export function f() {}\n");
    let (g, _) = run(tmp.path(), &["--no-entry-nodes"]);
    assert!(!g.contains("serverless::"), "{g}");
}

#[test]
fn handlers_wrapping_a_web_app_are_served_by_its_routes() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "serverless.yml",
        "service: api\nprovider:\n  name: aws\n  runtime: nodejs20.x\nfunctions:\n  api:\n    handler: src/handler.handler\n  py:\n    handler: py/app.handler\n    runtime: python3.12\n",
    );
    write(
        d,
        "src/app.js",
        "const express = require('express');\nconst app = express();\nfunction list(req, res) { res.json([]); }\napp.get('/users', list);\nmodule.exports = app;\n",
    );
    write(
        d,
        "src/handler.js",
        "const serverless = require('serverless-http');\nconst app = require('./app');\nmodule.exports.handler = serverless(app);\n",
    );
    write(
        d,
        "py/app.py",
        "from mangum import Mangum\nfrom fastapi import FastAPI\napp = FastAPI()\nhandler = Mangum(app)\n",
    );
    let (out, err) = run(d, &[]);
    assert!(out.contains("express::get('/users')"), "{out}");
    let cov = &err[err.find("framework coverage").unwrap()..];
    assert!(cov.contains("serverless-http (network, 1 entry)"), "{cov}");
    assert!(cov.contains("mangum (network, 1 entry)"), "{cov}");
    assert!(!cov.contains("resolve to no callable"), "{cov}");

    // With no route found anywhere, the wrapped handler is a named gap.
    fs::remove_file(d.join("src/app.js")).unwrap();
    fs::remove_file(d.join("py/app.py")).unwrap();
    let (_, err) = run(d, &[]);
    assert!(err.contains("seen, no rules serverless-http"), "{err}");
    assert!(err.contains("whose routes are the entry points"), "{err}");
}
