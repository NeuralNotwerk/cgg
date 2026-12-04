//! Lambda handlers named in deployment templates: AWS SAM and
//! CloudFormation (`AWS::Serverless::Function`, `AWS::Lambda::Function`)
//! and the Serverless Framework's `serverless.yml`.
//!
//! The runtime calls whatever a function's `Handler` names, so a handler
//! not called `handler`/`lambda_handler` is invisible to the convention
//! rules. These templates are read only for that: each function's handler
//! string, its runtime, its code directory and its event sources. Nothing
//! here makes an edge; `cgg_resolve::frameworks::deploy` turns each
//! handler into an entry on the callable it names.
//!
//! YAML and JSON templates are both parsed with the YAML grammar (JSON
//! is YAML flow syntax). A file is read only when its name is a
//! Serverless config (`serverless.yml`/`.yaml`) or its head names a
//! Lambda function resource type, so ordinary YAML and JSON are skipped
//! before parsing.

use std::path::Path;

use tree_sitter::{Node, Parser};

use crate::plugins::structured::{
    document_root, get, mapping_entries, scalar_text, unwrap,
};

/// Templates over this size are not read.
pub const MAX_TEMPLATE_BYTES: usize = 4 << 20;

/// One function a template deploys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployHandler {
    /// `serverless`, `aws-sam` or `aws-cloudformation`.
    pub source: &'static str,
    /// The function's logical name (resource id or `functions:` key).
    pub function: String,
    /// The name it is deployed under when the template states one
    /// (Serverless `name:`, CloudFormation `FunctionName:`), else empty:
    /// what an `Invoke` names it by.
    pub deployed_name: String,
    /// The handler as written: `handler.endpoint`, `src/app.lambda_handler`,
    /// `com.example.Order::handleRequest`.
    pub handler: String,
    /// `nodejs20.x`, `python3.12`, `java21`, … or empty.
    pub runtime: String,
    /// The code directory relative to the template's directory (SAM
    /// `CodeUri`, Serverless has none): empty for the template's own.
    pub code_dir: String,
    /// Event source types, lowercased: `api`, `httpapi`, `sqs`,
    /// `schedule`, `s3`, … Empty when the template declares none.
    pub events: Vec<String>,
    /// 1-based line of the handler value.
    pub line: u32,
}

/// Whether `path` could be a deployment template worth reading. Cheap:
/// the name, then the first 64 KiB of `head` for a Lambda resource type.
pub fn is_candidate(path: &Path, head: &[u8]) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if matches!(name, "serverless.yml" | "serverless.yaml") {
        return true;
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if !matches!(ext, "yml" | "yaml" | "json" | "template") {
        return false;
    }
    let head = &head[..head.len().min(64 << 10)];
    let has = |needle: &[u8]| head.windows(needle.len()).any(|w| w == needle);
    has(b"AWS::Serverless::Function") || has(b"AWS::Lambda::Function")
}

/// Every function `src` (the template at `path`) deploys.
pub fn read(path: &Path, src: &[u8]) -> Vec<DeployHandler> {
    if src.len() > MAX_TEMPLATE_BYTES {
        return Vec::new();
    }
    let mut parser = Parser::new();
    if parser
        .set_language(&tree_sitter_yaml::LANGUAGE.into())
        .is_err()
    {
        return Vec::new();
    }
    let Some(tree) = parser.parse(src, None) else {
        return Vec::new();
    };
    let Some(top) = document_root(tree.root_node()) else {
        return Vec::new();
    };
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let mut out = Vec::new();
    if name.starts_with("serverless.") {
        serverless(top, src, &mut out);
    }
    cloudformation(top, src, &mut out);
    out
}

fn text(n: Option<Node>, src: &[u8]) -> String {
    n.map(|n| scalar_text(n, src)).unwrap_or_default()
}

fn line(n: Node) -> u32 {
    n.start_position().row as u32 + 1
}

/// The items of a block or flow sequence.
fn sequence_items<'a>(node: Node<'a>) -> Vec<Node<'a>> {
    let node = unwrap(node);
    let mut out = Vec::new();
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        match child.kind() {
            "block_sequence_item" => {
                let mut ic = child.walk();
                if let Some(v) = child.named_children(&mut ic).next() {
                    out.push(unwrap(v));
                }
            }
            "flow_node" | "block_node" => out.push(unwrap(child)),
            _ => {}
        }
    }
    out
}

/// `functions: { name: { handler, runtime?, events: [ { type: … } ] } }`,
/// with `provider.runtime` as the default runtime.
fn serverless(top: Node, src: &[u8], out: &mut Vec<DeployHandler>) {
    let default_runtime = text(get(top, &["provider", "runtime"], src), src);
    let Some(functions) = get(top, &["functions"], src) else {
        return;
    };
    for (name, f) in mapping_entries(functions, src) {
        let Some(h) = get(f, &["handler"], src) else {
            continue;
        };
        let handler = scalar_text(h, src);
        if handler.is_empty() {
            continue;
        }
        let runtime = get(f, &["runtime"], src)
            .map(|r| scalar_text(r, src))
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| default_runtime.clone());
        let mut events = Vec::new();
        if let Some(ev) = get(f, &["events"], src) {
            for item in sequence_items(ev) {
                for (kind, _) in mapping_entries(item, src) {
                    events.push(kind.to_lowercase());
                }
            }
        }
        let deployed_name = text(get(f, &["name"], src), src);
        out.push(DeployHandler {
            source: "serverless",
            function: name,
            deployed_name,
            handler,
            runtime,
            code_dir: String::new(),
            events,
            line: line(h),
        });
    }
}

/// `Resources: { Id: { Type: AWS::Serverless::Function | AWS::Lambda::Function,
/// Properties: { Handler, Runtime, CodeUri, Events } } }`, with SAM's
/// `Globals.Function` supplying defaults. Serverless configs nest their
/// own CloudFormation under `resources.Resources`, read the same way.
fn cloudformation(top: Node, src: &[u8], out: &mut Vec<DeployHandler>) {
    let globals = get(top, &["Globals", "Function"], src);
    let global = |key: &str| text(globals.and_then(|g| get(g, &[key], src)), src);
    let resources = get(top, &["Resources"], src)
        .or_else(|| get(top, &["resources", "Resources"], src));
    let Some(resources) = resources else {
        return;
    };
    // `AWS::Lambda::EventSourceMapping` wires a queue or stream to a
    // function from outside it: `FunctionName: !Ref Fn` (or `!GetAtt
    // Fn.Arn`). The source type is read off the `EventSourceArn` when it
    // names one.
    let mut mapped: Vec<(String, String)> = Vec::new();
    for (_, res) in mapping_entries(resources, src) {
        if text(get(res, &["Type"], src), src) != "AWS::Lambda::EventSourceMapping" {
            continue;
        }
        let props = get(res, &["Properties"], src);
        let target = text(props.and_then(|p| get(p, &["FunctionName"], src)), src);
        let target = target.trim_end_matches(".Arn").to_string();
        let arn = text(props.and_then(|p| get(p, &["EventSourceArn"], src)), src)
            .to_lowercase();
        let kind = ["sqs", "kinesis", "dynamodb", "kafka", "mq", "docdb"]
            .into_iter()
            .find(|k| arn.contains(k))
            .unwrap_or("eventsourcemapping");
        if !target.is_empty() {
            mapped.push((target, kind.to_string()));
        }
    }
    for (id, res) in mapping_entries(resources, src) {
        let ty = text(get(res, &["Type"], src), src);
        let source = match ty.as_str() {
            "AWS::Serverless::Function" => "aws-sam",
            "AWS::Lambda::Function" => "aws-cloudformation",
            _ => continue,
        };
        let props = get(res, &["Properties"], src);
        let prop = |key: &str| props.and_then(|p| get(p, &[key], src));
        let handler_node = prop("Handler");
        let handler = text(handler_node, src);
        let handler = if handler.is_empty() && source == "aws-sam" {
            global("Handler")
        } else {
            handler
        };
        if handler.is_empty() {
            continue;
        }
        let runtime = Some(text(prop("Runtime"), src))
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| global("Runtime"));
        // `CodeUri: src/` (or `{Bucket, Key}` for code outside the tree).
        let code_dir = Some(text(prop("CodeUri"), src))
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| global("CodeUri"));
        let code_dir = if code_dir.starts_with("s3://") {
            String::new()
        } else {
            code_dir
        };
        let mut events = Vec::new();
        if let Some(ev) = prop("Events") {
            for (_, e) in mapping_entries(ev, src) {
                let t = text(get(e, &["Type"], src), src);
                if !t.is_empty() {
                    events.push(t.to_lowercase());
                }
            }
        }
        events.extend(
            mapped
                .iter()
                .filter(|(f, _)| *f == id)
                .map(|(_, k)| k.clone()),
        );
        // A literal `FunctionName` only (`!Sub`/`!Ref` build it).
        let deployed_name = text(prop("FunctionName"), src);
        let deployed_name = if deployed_name.contains(['$', '!', '{']) {
            String::new()
        } else {
            deployed_name
        };
        out.push(DeployHandler {
            source,
            function: id,
            deployed_name,
            handler,
            runtime,
            code_dir: code_dir
                .trim_end_matches('/')
                .trim_start_matches("./")
                .to_string(),
            events,
            line: handler_node
                .or(prop("CodeUri"))
                .map_or_else(|| line(res), line),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serverless_functions_and_their_events() {
        let src = b"service: s\nprovider:\n  name: aws\n  runtime: nodejs20.x\nfunctions:\n  producer:\n    handler: handler.producer\n    events:\n      - httpApi:\n          path: /jobs\n  worker:\n    handler: handler.worker\n    events:\n      - sqs:\n          arn: !GetAtt Q.Arn\n";
        let h = read(Path::new("serverless.yml"), src);
        assert_eq!(h.len(), 2, "{h:?}");
        assert_eq!(h[0].handler, "handler.producer");
        assert_eq!(h[0].events, ["httpapi"]);
        assert_eq!(h[0].runtime, "nodejs20.x");
        assert_eq!(h[0].line, 7);
        assert_eq!(h[1].events, ["sqs"]);
    }

    #[test]
    fn sam_functions_take_globals() {
        let src = b"Transform: AWS::Serverless-2016-10-31\nGlobals:\n  Function:\n    Runtime: nodejs20.x\n    CodeUri: src/\nResources:\n  App:\n    Type: AWS::Serverless::Function\n    Properties:\n      Handler: app.handler\n  Q:\n    Type: AWS::SQS::Queue\n  Consumer:\n    Type: AWS::Serverless::Function\n    Properties:\n      CodeUri: java/\n      Runtime: java21\n      Handler: com.example.OrderConsumer::handleRequest\n      Events:\n        FromQueue:\n          Type: SQS\n";
        assert!(is_candidate(Path::new("template.yaml"), src));
        let h = read(Path::new("template.yaml"), src);
        assert_eq!(h.len(), 2, "{h:?}");
        assert_eq!(
            (h[0].code_dir.as_str(), h[0].runtime.as_str()),
            ("src", "nodejs20.x")
        );
        assert_eq!(h[1].events, ["sqs"]);
        assert_eq!(h[1].code_dir, "java");
    }

    #[test]
    fn json_cloudformation_is_read_too() {
        let src = br#"{"Resources": {"F": {"Type": "AWS::Lambda::Function", "Properties": {"Handler": "index.main", "Runtime": "python3.12"}}}}"#;
        assert!(is_candidate(Path::new("stack.json"), src));
        let h = read(Path::new("stack.json"), src);
        assert_eq!(h.len(), 1, "{h:?}");
        assert_eq!(
            (h[0].source, h[0].handler.as_str()),
            ("aws-cloudformation", "index.main")
        );
    }

    #[test]
    fn an_event_source_mapping_is_an_event_of_its_function() {
        let src = b"Resources:\n  Worker:\n    Type: AWS::Lambda::Function\n    Properties:\n      Handler: w.main\n  Map:\n    Type: AWS::Lambda::EventSourceMapping\n    Properties:\n      FunctionName: !Ref Worker\n      EventSourceArn: !GetAtt Jobs.Arn\n";
        let h = read(Path::new("t.yaml"), src);
        assert_eq!(h[0].events, ["eventsourcemapping"]);
    }

    #[test]
    fn ordinary_yaml_is_not_a_candidate() {
        assert!(!is_candidate(
            Path::new("config.yml"),
            b"name: x\nitems: [1, 2]\n"
        ));
        assert!(!is_candidate(
            Path::new("main.py"),
            b"AWS::Lambda::Function"
        ));
    }
}
