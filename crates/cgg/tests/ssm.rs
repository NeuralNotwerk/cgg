//! AWS Systems Manager documents: their script steps read as Python,
//! PowerShell or Bash, step handlers entered as `aws-ssm` entries, and
//! ordinary YAML/JSON left alone.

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

const RUNBOOK: &str = "---
description: |
  ### Scale a table
schemaVersion: '0.3'
parameters:
  TableId:
    type: String
  MinRead:
    type: String
mainSteps:
  - name: CalculateMaxCapacity
    action: aws:executeScript
    inputs:
      InputPayload:
        MinRead: '{{ MinRead }}'
      Runtime: python3.11
      Handler: calculate_max_capacity
      Script: |
        def calculate_max_capacity(event, _):
            return double(event['MinRead'])

        def double(x):
            return int(x) * 2
  - name: ParseInput
    action: 'aws:executeScript'
    inputs:
      Runtime: python3.11
      Handler: parse_event
      Script: |-
        %%SCRIPT=common/parse_input.py%%
  - name: Missing
    action: aws:executeScript
    inputs:
      Runtime: python3.11
      Handler: nowhere
      Script: |-
        %%SCRIPT=common/parse_input.py%%
";

const COMMAND: &str = r#"{
  "schemaVersion":"2.2",
  "parameters": {"LogLevel": {"type": "String"}},
  "mainSteps": [
    {
      "action":"aws:runPowerShellScript",
      "name":"Win",
      "inputs": {
        "runCommand":[
          "$level = '{{ LogLevel }}'",
          "Set-Level $level"
        ]
      }
    },
    {
      "action":"aws:runShellScript",
      "name":"Linux",
      "inputs": {"runCommand": ["LEVEL='{{ LogLevel }}'"]}
    }
  ]
}
"#;

#[test]
fn script_steps_are_read_and_entered() {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "playbooks/docs/Scale.yaml", RUNBOOK);
    write(
        tmp.path(),
        "playbooks/common/parse_input.py",
        "def parse_event(event, _):\n    return event\n",
    );
    write(
        tmp.path(),
        "other/common/parse_input.py",
        "def parse_event(event, _):\n    return None\n",
    );
    write(tmp.path(), "commands/Logs.json", COMMAND);
    // Not documents: no script step, no `schemaVersion`, a descriptor.
    write(
        tmp.path(),
        "ops/api-only.yaml",
        "schemaVersion: '0.3'\nmainSteps:\n  - name: Describe\n    action: aws:executeAwsApi\n    inputs:\n      Service: ec2\n      Api: DescribeInstances\n",
    );
    write(tmp.path(), "k8s/pod.yaml", "apiVersion: v1\nkind: Pod\n");
    write(
        tmp.path(),
        "api/openapi.yaml",
        "openapi: 3.0.0\ninfo:\n  title: x\n  version: '1'\npaths: {}\n",
    );

    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let files = g["files"].as_object().unwrap();
    let path_of = |c: &serde_json::Value| {
        files[c["file"].as_str().unwrap()]["path"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let via = |rel: &str| {
        files
            .values()
            .find(|f| f["path"].as_str().unwrap().ends_with(rel))
            .map(|f| {
                (
                    f["language"].as_str().unwrap_or("").to_string(),
                    f["detected_via"].as_str().unwrap_or("").to_string(),
                )
            })
    };
    assert_eq!(
        via("docs/Scale.yaml"),
        Some(("python".into(), "content:ssm".into()))
    );
    assert_eq!(
        via("commands/Logs.json"),
        Some(("powershell".into(), "content:ssm".into()))
    );
    assert_eq!(via("ops/api-only.yaml"), None);
    assert_eq!(via("k8s/pod.yaml"), None);
    assert_eq!(
        via("api/openapi.yaml").map(|v| v.1),
        Some("content:openapi".into())
    );

    let c = g["callables"].as_object().unwrap();
    let find = |rel: &str, name: &str| {
        c.iter()
            .filter(|(_, v)| path_of(v).ends_with(rel) && v["simple_name"] == name)
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<Vec<_>>()
    };
    // The script keeps its document lines.
    let calc = find("docs/Scale.yaml", "calculate_max_capacity");
    assert_eq!(calc.len(), 1);
    assert_eq!(calc[0].1["start_line"], 19);
    let attrs: Vec<&str> = calc[0].1["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert!(attrs.contains(&"ssm-input:MinRead"), "{attrs:?}");
    let win = find("commands/Logs.json", "ssm_step_Win");
    assert_eq!(win.len(), 1);
    let attrs = win[0].1["attributes"].to_string();
    assert!(attrs.contains("ssm-interpolated:LogLevel"), "{attrs}");
    // The Bash step of a PowerShell document is not read.
    assert!(find("commands/Logs.json", "ssm_step_Linux").is_empty());

    let edges = g["edges"].as_array().unwrap();
    let qn = |id: &str| c[id]["qualified_name"].as_str().unwrap().to_string();
    let callers = |id: &str| -> Vec<String> {
        edges
            .iter()
            .filter(|e| e["dst"] == id)
            .map(|e| qn(e["src"].as_str().unwrap()))
            .collect()
    };
    // Calls inside the script, and entries for the handlers.
    let double = find("docs/Scale.yaml", "double");
    assert!(
        callers(&double[0].0)
            .iter()
            .any(|q| q.ends_with("calculate_max_capacity"))
    );
    assert!(
        callers(&calc[0].0)
            .iter()
            .any(|q| q.contains("aws-ssm::CalculateMaxCapacity"))
    );
    // The include resolves to the copy nearest the document.
    let near = find("playbooks/common/parse_input.py", "parse_event");
    let far = find("other/common/parse_input.py", "parse_event");
    assert!(
        callers(&near[0].0)
            .iter()
            .any(|q| q.contains("aws-ssm::ParseInput"))
    );
    assert!(callers(&far[0].0).is_empty());
    assert!(
        callers(&win[0].0)
            .iter()
            .any(|q| q.contains("aws-ssm::Win"))
    );
    // A handler that names nothing, and the unread step, are gaps.
    assert!(stderr.contains("common/parse_input.py#nowhere"), "{stderr}");
    assert!(stderr.contains("#ssm_step_Linux"), "{stderr}");
}
