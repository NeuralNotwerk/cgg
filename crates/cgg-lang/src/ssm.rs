//! AWS Systems Manager documents (Automation and Command, YAML or JSON)
//! read for the scripts they embed.
//!
//! A document is recognised by a root `schemaVersion` with `mainSteps`
//! (or schema 1.2 `runtimeConfig`) holding script steps:
//!
//! - `aws:executeScript`: `inputs.Script` in `inputs.Runtime`
//!   (`python3.x` → Python, `PowerShell …` → PowerShell), `Handler`
//!   naming the entry function; `%%SCRIPT=path%%` is a build-time include
//!   of a script file, whose `Handler` is that file's function;
//! - `aws:runShellScript` / `aws:runPowerShellScript`: `inputs.runCommand`
//!   (or `commands`) lines, wrapped in a function `ssm_step_<Name>` so the
//!   step is a callable.
//!
//! A file holds one language, so the document is read as the language of
//! most of its script steps (the first step's breaking a tie); steps in
//! another language are reported, not read. [`to_script`] places every
//! read script line on its own line of the document (block scalars and
//! one-string-per-line command arrays keep their rows; a JSON string with
//! `\n` escapes is appended after the last line). `{{ Param }}` in a step
//! is a parameter interpolated into code; `InputPayload` values naming one
//! pass it in as data.

use std::path::Path;

use tree_sitter::{Node, Parser};

use crate::plugins::structured::{document_root, get, mapping_entries, unwrap};

/// `DetectResult::detected_via` of a document read for its scripts.
pub const DETECTED_VIA: &str = "content:ssm";

/// Attribute on a step's function: a document parameter interpolated
/// into its code (`ssm-interpolated:LogLevel`), which the document's
/// caller controls.
pub const INTERPOLATED_ATTR: &str = "ssm-interpolated";

/// Attribute on a step's function: a parameter passed in as data
/// through `InputPayload` (`ssm-input:TableId`).
pub const INPUT_ATTR: &str = "ssm-input";

/// Documents over this size are not read.
pub const MAX_DOCUMENT_BYTES: usize = 4 << 20;

/// One script step of a document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SsmStep {
    /// The step's `name`.
    pub name: String,
    /// `aws:executeScript`, `aws:runShellScript`, …
    pub action: String,
    /// `python`, `powershell` or `bash`.
    pub language: &'static str,
    /// The function the step runs: `Handler`, or `ssm_step_<name>` for
    /// a command step.
    pub function: String,
    /// `%%SCRIPT=path%%`: the included script file, relative as written.
    pub include: Option<String>,
    /// Parameters interpolated into the script or commands (`{{ X }}`).
    pub interpolated: Vec<String>,
    /// Parameters passed in through `InputPayload`.
    pub inputs: Vec<String>,
    /// 1-based line of the step.
    pub line: u32,
    /// Whether the document is read as this step's language.
    pub read: bool,
}

/// What [`read`] found in a document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SsmDocument {
    /// The document's parameters.
    pub parameters: Vec<String>,
    pub steps: Vec<SsmStep>,
    /// The language the document is read as.
    pub language: &'static str,
}

/// Whether `head` (a YAML/JSON file's first bytes) could open an SSM
/// document: a `schemaVersion` key.
pub fn may_be_document(head: &[u8]) -> bool {
    let head = &head[..head.len().min(64 << 10)];
    head.windows(13).any(|w| w == b"schemaVersion")
}

/// The language a document at `src` is read as, when it is one.
pub fn language(src: &[u8]) -> Option<&'static str> {
    let d = read(src)?;
    (!d.language.is_empty()).then_some(d.language)
}

fn parse(src: &[u8]) -> Option<tree_sitter::Tree> {
    if src.len() > MAX_DOCUMENT_BYTES {
        return None;
    }
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_yaml::LANGUAGE.into())
        .ok()?;
    parser.parse(src, None)
}

/// The document in `src`, when it is an SSM document with script steps.
pub fn read(src: &[u8]) -> Option<SsmDocument> {
    let tree = parse(src)?;
    let top = document_root(tree.root_node())?;
    let doc = steps_of(top, src)?;
    Some(doc.0)
}

/// Step nodes of a document: (step, its script value nodes).
fn steps_of<'a>(top: Node<'a>, src: &[u8]) -> Option<(SsmDocument, Vec<Vec<Node<'a>>>)> {
    get(top, &["schemaVersion"], src)?;
    let parameters: Vec<String> = get(top, &["parameters"], src)
        .map(|p| {
            mapping_entries(p, src)
                .into_iter()
                .map(|(k, _)| k)
                .collect()
        })
        .unwrap_or_default();
    let mut steps = Vec::new();
    let mut scripts: Vec<Vec<Node<'a>>> = Vec::new();
    if let Some(main) = get(top, &["mainSteps"], src) {
        for step in items(main) {
            let field = |k: &str| {
                get(step, &[k], src)
                    .map(|n| scalar(n, src))
                    .unwrap_or_default()
            };
            let action = field("action");
            let name = field("name");
            let inputs = get(step, &["inputs"], src);
            if let Some((s, nodes)) = script_step(&name, &action, inputs, src, step) {
                steps.push(s);
                scripts.push(nodes);
            }
        }
    }
    // Schema 1.2: `runtimeConfig: { "aws:runShellScript": { properties: [ { runCommand } ] } }`.
    if let Some(rc) = get(top, &["runtimeConfig"], src) {
        for (action, body) in mapping_entries(rc, src) {
            let props = get(body, &["properties"], src)
                .map(items)
                .unwrap_or_default();
            for (k, p) in props.into_iter().enumerate() {
                let name =
                    get(p, &["id"], src)
                        .map(|n| scalar(n, src))
                        .unwrap_or_else(|| {
                            format!("{}{}", action.trim_start_matches("aws:"), k)
                        });
                if let Some((s, nodes)) = script_step(&name, &action, Some(p), src, p) {
                    steps.push(s);
                    scripts.push(nodes);
                }
            }
        }
    }
    if steps.is_empty() {
        return None;
    }
    // The language of most steps; the first step's breaks a tie.
    let mut best = steps[0].language;
    let mut best_n = 0;
    for s in &steps {
        let n = steps.iter().filter(|t| t.language == s.language).count();
        if n > best_n {
            best = s.language;
            best_n = n;
        }
    }
    for s in &mut steps {
        s.read = s.language == best;
    }
    Some((
        SsmDocument {
            parameters,
            steps,
            language: best,
        },
        scripts,
    ))
}

/// A script step, and the value nodes holding its code.
fn script_step<'a>(
    name: &str,
    action: &str,
    inputs: Option<Node<'a>>,
    src: &[u8],
    step: Node<'a>,
) -> Option<(SsmStep, Vec<Node<'a>>)> {
    let inputs = inputs?;
    let line = step.start_position().row as u32 + 1;
    let mut s = SsmStep {
        name: name.to_string(),
        action: action.to_string(),
        line,
        ..Default::default()
    };
    let nodes: Vec<Node<'a>>;
    match action {
        "aws:executeScript" => {
            let runtime = get(inputs, &["Runtime"], src)
                .map(|n| scalar(n, src))
                .unwrap_or_default();
            s.language = if runtime.to_ascii_lowercase().starts_with("powershell") {
                "powershell"
            } else {
                "python"
            };
            s.function = get(inputs, &["Handler"], src)
                .map(|n| scalar(n, src))
                .unwrap_or_default();
            let script = get(inputs, &["Script"], src);
            if let Some(sc) = script {
                let text = decode(sc, src);
                let t = text.trim();
                if let Some(path) = t
                    .strip_prefix("%%SCRIPT=")
                    .and_then(|r| r.strip_suffix("%%"))
                {
                    s.include = Some(path.trim().to_string());
                }
                s.interpolated = interpolations(&text);
            }
            if let Some(p) = get(inputs, &["InputPayload"], src) {
                let mut found = Vec::new();
                collect_interpolations(p, src, &mut found);
                s.inputs = found;
            }
            nodes = script.filter(|_| s.include.is_none()).into_iter().collect();
        }
        "aws:runShellScript" | "aws:runPowerShellScript" => {
            s.language = if action == "aws:runShellScript" {
                "bash"
            } else {
                "powershell"
            };
            let cmd = get(inputs, &["runCommand"], src)
                .or_else(|| get(inputs, &["commands"], src))?;
            let mut text = String::new();
            let list = items(cmd);
            nodes = if list.is_empty() { vec![cmd] } else { list };
            for n in &nodes {
                text.push_str(&decode(*n, src));
                text.push('\n');
            }
            s.interpolated = interpolations(&text);
            s.function = format!("ssm_step_{}", sanitize(name));
        }
        _ => return None,
    }
    Some((s, nodes))
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// `{{ Name }}` parameter names in `text`, in order, once each.
fn interpolations(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("{{") {
        let body = &rest[i + 2..];
        let Some(e) = body.find("}}") else { break };
        let name = body[..e].trim();
        if !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == ':')
            && !out.iter().any(|o| o == name)
        {
            out.push(name.to_string());
        }
        rest = &body[e + 2..];
    }
    out
}

fn collect_interpolations(n: Node, src: &[u8], out: &mut Vec<String>) {
    let u = unwrap(n);
    let entries = mapping_entries(u, src);
    if entries.is_empty() {
        for v in interpolations(&scalar(u, src)) {
            if !out.contains(&v) {
                out.push(v);
            }
        }
        return;
    }
    for (_, v) in entries {
        collect_interpolations(v, src, out);
    }
}

/// The items of a block or flow sequence (empty for anything else).
fn items(node: Node) -> Vec<Node> {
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

fn scalar(n: Node, src: &[u8]) -> String {
    decode(n, src).trim().to_string()
}

/// A scalar's value: a block scalar dedented, a quoted string unescaped.
fn decode(n: Node, src: &[u8]) -> String {
    let u = unwrap(n);
    let t = u.utf8_text(src).unwrap_or("");
    if u.kind() == "block_scalar" {
        return block_lines(t).join("\n");
    }
    let t = t.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        return unescape(&t[1..t.len() - 1]);
    }
    if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        return t[1..t.len() - 1].replace("''", "'");
    }
    t.to_string()
}

/// A block scalar's content lines (after its `|`/`>` indicator line),
/// dedented by their common indentation.
fn block_lines(t: &str) -> Vec<String> {
    let lines: Vec<&str> = t.lines().skip(1).collect();
    let indent = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    lines
        .iter()
        .map(|l| {
            if l.len() >= indent {
                l[indent..].to_string()
            } else {
                String::new()
            }
        })
        .collect()
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => {}
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                if let Some(ch) =
                    u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
                {
                    out.push(ch);
                }
            }
            Some(o) => out.push(o),
            None => {}
        }
    }
    out
}

/// The document's `language` scripts, each on its own lines (see the
/// module docs); every other line blank. `None` when `src` is no SSM
/// document.
pub fn to_script(_path: &Path, src: &[u8]) -> Option<Vec<u8>> {
    let tree = parse(src)?;
    let top = document_root(tree.root_node())?;
    let (doc, scripts) = steps_of(top, src)?;
    let text = String::from_utf8_lossy(src);
    let n_rows = text.split('\n').count();
    let mut rows: Vec<String> = vec![String::new(); n_rows];
    let mut tail: Vec<String> = Vec::new();
    for (step, nodes) in doc.steps.iter().zip(&scripts) {
        if !step.read || nodes.is_empty() {
            continue;
        }
        let command = step.action != "aws:executeScript";
        let first_row = nodes
            .iter()
            .map(|n| n.start_position().row)
            .min()
            .unwrap_or(0);
        let mut last_row = first_row;
        for n in nodes {
            let u = unwrap(*n);
            if u.kind() == "block_scalar" {
                let r0 = u.start_position().row + 1;
                for (k, l) in block_lines(u.utf8_text(src).unwrap_or(""))
                    .into_iter()
                    .enumerate()
                {
                    if let Some(row) = rows.get_mut(r0 + k) {
                        row.push_str(&l);
                        last_row = last_row.max(r0 + k);
                    }
                }
                continue;
            }
            let v = decode(u, src);
            let row = u.start_position().row;
            if v.contains('\n') {
                // A JSON string holding a whole script: after the document.
                if command {
                    tail.push(format!("{}() {{", step.function));
                }
                tail.extend(v.lines().map(str::to_string));
                if command {
                    tail.push("}".into());
                }
                continue;
            }
            let r = &mut rows[row];
            if !r.is_empty() {
                r.push_str("; ");
            }
            r.push_str(&v);
            last_row = last_row.max(row);
        }
        if command {
            let (open, close) = if step.language == "powershell" {
                (format!("function {} {{ ", step.function), "}")
            } else {
                (format!("{}() {{ ", step.function), "}")
            };
            rows[first_row].insert_str(0, &open);
            // Close on the first free line after the commands.
            match (last_row + 1..n_rows).find(|&r| rows[r].is_empty()) {
                Some(r) => rows[r].push_str(close),
                None => tail.push(close.to_string()),
            }
        }
    }
    let mut out = rows.join("\n");
    if !tail.is_empty() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&tail.join("\n"));
        out.push('\n');
    }
    Some(out.into_bytes())
}

/// Mark each read step's function with the parameters it interpolates
/// and receives, and the action that runs it (`ssm-step:aws:runShellScript`).
pub fn annotate(doc: &SsmDocument, facts: &mut cgg_core::FileFacts) {
    for step in doc.steps.iter().filter(|s| s.read && s.include.is_none()) {
        for d in facts
            .definitions
            .iter_mut()
            .filter(|d| d.simple_name == step.function)
        {
            let mut add = |a: String| {
                if !d.attributes.contains(&a) {
                    d.attributes.push(a);
                }
            };
            add(format!("ssm-step:{}", step.action));
            for p in &step.interpolated {
                add(format!("{INTERPOLATED_ATTR}:{p}"));
            }
            for p in &step.inputs {
                add(format!("{INPUT_ATTR}:{p}"));
            }
        }
    }
}

/// The step functions a document runs, as deployment handlers (source
/// `aws-ssm`): `handler` is `file#function`, the file empty for the
/// document itself or the `%%SCRIPT=` include as written; `function` is
/// the step's name. A step in a language the document is not read as
/// names nothing in the graph, so it is reported as a gap.
pub fn handlers(src: &[u8]) -> Vec<crate::deploy::DeployHandler> {
    let Some(doc) = read(src) else {
        return Vec::new();
    };
    doc.steps
        .iter()
        .filter(|s| !s.function.is_empty())
        .map(|s| crate::deploy::DeployHandler {
            deployed_name: String::new(),
            source: "aws-ssm",
            function: s.name.clone(),
            handler: format!("{}#{}", s.include.as_deref().unwrap_or(""), s.function),
            runtime: s.language.to_string(),
            code_dir: String::new(),
            events: Vec::new(),
            line: s.line,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUNBOOK: &str = "---\ndescription: |\n  ### Doc\nschemaVersion: '0.3'\nparameters:\n  TableId:\n    type: String\n  MinRead:\n    type: String\nmainSteps:\n  - name: CalculateMaxCapacity\n    action: aws:executeScript\n    inputs:\n      InputPayload:\n        MinRead: '{{ MinRead }}'\n      Runtime: python3.11\n      Handler: calculate_max_capacity\n      Script: |\n        def calculate_max_capacity(event, _):\n            return helper(event['MinRead'])\n\n        def helper(x):\n            return int(x) * 2\n  - name: Include\n    action: 'aws:executeScript'\n    inputs:\n      Runtime: python3.11\n      Handler: parse_event\n      Script: |-\n        %%SCRIPT=common/parse_input.py%%\n";

    #[test]
    fn automation_runbook_scripts_keep_their_lines() {
        let d = read(RUNBOOK.as_bytes()).unwrap();
        assert_eq!(d.language, "python");
        assert_eq!(d.parameters, ["TableId", "MinRead"]);
        assert_eq!(d.steps[0].function, "calculate_max_capacity");
        assert_eq!(d.steps[0].inputs, ["MinRead"]);
        assert_eq!(d.steps[1].include.as_deref(), Some("common/parse_input.py"));
        let out = String::from_utf8(
            to_script(Path::new("r.yaml"), RUNBOOK.as_bytes()).unwrap(),
        )
        .unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(
            out.split('\n').count(),
            RUNBOOK.split('\n').count(),
            "{out}"
        );
        assert_eq!(lines[18], "def calculate_max_capacity(event, _):");
        assert_eq!(lines[19], "    return helper(event['MinRead'])");
        assert_eq!(lines[21], "def helper(x):");
        // The include is not inlined; nothing else is code.
        assert!(!out.contains("%%SCRIPT"), "{out}");
        assert!(lines[..18].iter().all(|l| l.is_empty()), "{out}");
    }

    #[test]
    fn command_document_wraps_steps_and_reports_other_languages() {
        let src = "{\n  \"schemaVersion\":\"2.2\",\n  \"parameters\": {\"LogLevel\": {\"type\": \"String\"}},\n  \"mainSteps\": [\n    {\n      \"action\":\"aws:runPowerShellScript\",\n      \"name\":\"Win\",\n      \"inputs\": {\n        \"runCommand\":[\n          \"$level = '{{ LogLevel }}'\",\n          \"Set-Level $level\"\n        ]\n      }\n    },\n    {\n      \"action\":\"aws:runShellScript\",\n      \"name\":\"Linux\",\n      \"inputs\": {\"runCommand\": [\"LEVEL='{{ LogLevel }}'\"]}\n    }\n  ]\n}\n";
        let d = read(src.as_bytes()).unwrap();
        assert_eq!(d.language, "powershell");
        assert_eq!(d.steps[0].interpolated, ["LogLevel"]);
        assert!(d.steps[0].read && !d.steps[1].read);
        let out =
            String::from_utf8(to_script(Path::new("c.json"), src.as_bytes()).unwrap())
                .unwrap();
        assert_eq!(out.split('\n').count(), src.split('\n').count(), "{out}");
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(
            lines[9],
            "function ssm_step_Win { $level = '{{ LogLevel }}'"
        );
        assert_eq!(lines[10], "Set-Level $level");
        assert_eq!(lines[11], "}");
        assert!(!out.contains("LEVEL="), "{out}");
    }

    #[test]
    fn other_yaml_is_not_a_document() {
        assert!(read(b"apiVersion: v1\nkind: Pod\n").is_none());
        assert!(read(b"schemaVersion: 1\nsteps: []\n").is_none());
    }
}
