//! Opt-in, demand-driven Python taint analysis.
//!
//! The ordinary call-graph pipeline pays nothing for this module. When taint
//! rules are supplied, cgg reparses Python files once, slices the call graph
//! to components that hold both a source and a sink, and computes
//! compositional per-function summaries shared by every rule of the run.

mod engine;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use cgg_core::graph::{CallableKind, Graph};
use cgg_core::ids::{CallableId, FileId};
use cgg_lang::{PluginRegistry, parser::ParserPool};
use regex::Regex;
use serde::Serialize;
use tree_sitter::{Node, Tree};

const MAX_TRACE_STEPS: usize = 64;
const MAX_DYNAMIC_TARGETS: usize = 64;

/// Stable, structured result returned to library callers and rendered by the CLI.
#[derive(Clone, Debug, Serialize)]
pub struct TaintReport {
    pub schema: &'static str,
    pub language: &'static str,
    pub findings: Vec<TaintFinding>,
    pub stats: TaintStats,
    pub limitations: Vec<&'static str>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaintStats {
    pub python_callables: usize,
    pub sliced_callables: usize,
    pub parsed_files: usize,
    pub iterations: usize,
    /// False when the fixed point hit its pass budget; findings may then be
    /// missing flows that further passes would have found.
    pub converged: bool,
    /// True when the fixed point converged and no bounded abstraction
    /// dropped facts. A report with `complete: false` may miss flows.
    pub complete: bool,
    /// Every bounded abstraction that gave way during the run.
    pub truncations: Vec<TaintTruncation>,
    pub registrar_specs: usize,
    pub registered_callables: usize,
    pub registry_returning_callables: usize,
    pub propagated_registry_aliases: usize,
    pub inferred_registry_edges: usize,
    pub inferred_method_edges: usize,
    pub inferred_dispatch_edges: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaintTruncation {
    /// Which bounded abstraction gave way.
    pub cap: &'static str,
    /// True when facts were dropped, so flows may be missing; false when they
    /// were merged under a coarser key, so findings may be spurious.
    pub lossy: bool,
    /// How many times it happened during the run.
    pub events: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaintFinding {
    pub rule: String,
    pub source: String,
    pub sink: String,
    pub callable: String,
    pub path: String,
    pub line: u32,
    pub trace: Vec<TaintStep>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TaintStep {
    pub callable: String,
    pub path: String,
    pub line: u32,
    pub operation: String,
}

/// Render the human-readable report the CLI writes for `--taint-format text`.
pub fn render_text(report: &TaintReport, out: &mut dyn Write) -> io::Result<()> {
    writeln!(
        out,
        "cgg taint report: {} finding(s), {} of {} Python callable(s) sliced, {} iteration(s)",
        report.findings.len(),
        report.stats.sliced_callables,
        report.stats.python_callables,
        report.stats.iterations,
    )?;
    for finding in &report.findings {
        writeln!(
            out,
            "\n{}:{}: [{}] {} -> {} [{}]",
            finding.path,
            finding.line,
            finding.rule,
            finding.source,
            finding.sink,
            finding.callable
        )?;
        for step in &finding.trace {
            writeln!(
                out,
                "  {}:{}  {}  ({})",
                step.path, step.line, step.operation, step.callable
            )?;
        }
    }
    if report.findings.is_empty() {
        writeln!(out, "  (no selected source reaches a selected sink)")?;
    }
    writeln!(out, "\nCoverage: {}", report.limitations.join("; "))
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Port {
    Return,
    Any,
    Index(usize),
    Name(String),
}

#[derive(Debug)]
struct Selector {
    raw: String,
    pattern: Regex,
    port: Port,
    global: bool,
    literal: bool,
}

impl Selector {
    fn parse(raw: &str, source: bool) -> Result<Self> {
        let (global, literal, selector) =
            if let Some(pattern) = raw.strip_prefix("global:") {
                (true, false, pattern)
            } else if let Some(pattern) = raw.strip_prefix("literal:") {
                (false, true, pattern)
            } else {
                (false, false, raw)
            };
        let default = if source { Port::Return } else { Port::Any };
        let (pattern, port) = if global || literal {
            (selector, default)
        } else {
            split_port(selector, source, default)?
        };
        if pattern.is_empty() {
            bail!("empty taint selector in {raw:?}");
        }
        Ok(Self {
            raw: raw.to_string(),
            pattern: Regex::new(pattern)
                .with_context(|| format!("invalid taint selector regex {pattern:?}"))?,
            port,
            global,
            literal,
        })
    }

    fn matches<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> bool {
        !self.global
            && !self.literal
            && names.into_iter().any(|name| self.pattern.is_match(name))
    }

    fn matches_callable(&self, name: &str) -> bool {
        !self.global && !self.literal && self.pattern.is_match(name)
    }

    #[cfg(test)]
    fn matches_global(&self, access: &str) -> bool {
        self.global && self.pattern.is_match(access)
    }
}

#[derive(Debug)]
struct SanitizerSelector {
    pattern: Regex,
    port: Port,
}

impl SanitizerSelector {
    fn parse(raw: &str) -> Result<Self> {
        let (pattern, port) = split_port(raw, false, Port::Return)?;
        if pattern.is_empty() {
            bail!("empty taint sanitizer selector in {raw:?}");
        }
        Ok(Self {
            pattern: Regex::new(pattern)
                .with_context(|| format!("invalid taint sanitizer regex {pattern:?}"))?,
            port,
        })
    }

    fn matches<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> bool {
        names.into_iter().any(|name| self.pattern.is_match(name))
    }
}

/// Splits `REGEX@PORT`. A suffix that cannot be a port stays part of the
/// regex (`a@(b|c)`), but one that names a port shape (`#N`, `*`) and is
/// malformed is an error rather than a silently impossible pattern.
fn split_port(raw: &str, source: bool, default: Port) -> Result<(&str, Port)> {
    let Some((pattern, suffix)) = raw.rsplit_once('@') else {
        return Ok((raw, default));
    };
    if let Some(port) = parse_port(suffix, source) {
        return Ok((pattern, port));
    }
    if suffix.starts_with('#') {
        bail!("invalid taint port @{suffix} in {raw:?}: expected @#N with N >= 0");
    }
    if suffix == "*" {
        bail!(
            "invalid taint port @* in {raw:?}: a source selects @return, @#N or a name"
        );
    }
    Ok((raw, default))
}

fn parse_port(raw: &str, source: bool) -> Option<Port> {
    match raw {
        "return" => Some(Port::Return),
        "*" if !source => Some(Port::Any),
        _ if raw.strip_prefix('#').is_some() => raw
            .strip_prefix('#')
            .and_then(|n| n.parse().ok())
            .map(Port::Index),
        _ if !raw.is_empty()
            && raw.chars().all(|c| c == '_' || c.is_ascii_alphanumeric()) =>
        {
            Some(Port::Name(raw.to_string()))
        }
        _ => None,
    }
}

struct ParsedFile {
    path: String,
    source: Vec<u8>,
    tree: Tree,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ParamKind {
    Normal,
    VarArgs,
    KwArgs,
}

#[derive(Clone, Debug)]
struct ParamSpec {
    name: String,
    kind: ParamKind,
    default: Option<(usize, usize)>,
    annotation: Option<String>,
}

#[derive(Clone, Debug)]
struct Decorator {
    text: String,
    start: usize,
    end: usize,
}

#[derive(Clone, Debug)]
struct Function {
    id: CallableId,
    file: FileId,
    start: usize,
    end: usize,
    params: Vec<String>,
    specs: Vec<ParamSpec>,
    decorators: Vec<Decorator>,
    class: Option<String>,
    parent: Option<CallableId>,
    stub: bool,
}

#[derive(Clone, Debug)]
struct FunctionNode {
    start: usize,
    end: usize,
    name: String,
    specs: Vec<ParamSpec>,
    decorators: Vec<Decorator>,
    class: Option<String>,
    parent: Option<(usize, usize)>,
    stub: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct RegistrarSpec {
    registrar: String,
    registry: String,
    parameter: usize,
    slot: usize,
    offset: usize,
}

#[derive(Clone, Copy, Debug, Default)]
struct DynamicEdgeStats {
    registrar_specs: usize,
    registered_callables: usize,
    registry_returning_callables: usize,
    propagated_registry_aliases: usize,
    inferred_registry_edges: usize,
    inferred_method_edges: usize,
    inferred_dispatch_edges: usize,
}

/// Analyze Python value flow from selected source ports to selected sink ports.
///
/// Callable selector syntax is `REGEX[@PORT]`. Source ports default to
/// `return`; sink ports default to `*`. Ports are `return`, `*`, `#N`, a
/// parameter name, or `self` for a method receiver. `global:REGEX` selects
/// reads (sources) or writes (sinks) of matching Python access paths, and
/// `literal:REGEX` selects string literals (sources) or string-building
/// expressions whose literal text matches (sinks). The command-line selectors
/// form the rule `default`; `rules` adds every rule of a JSON rules file.
pub(crate) fn analyze(
    graph: &Graph,
    source_specs: &[String],
    sink_specs: &[String],
    sanitizer_specs: &[String],
    rules: Option<&Path>,
) -> Result<TaintReport> {
    // Counts from an earlier run on this thread must not leak into this one.
    engine::take_cap_events();
    let rules = engine::RuleSet::load(source_specs, sink_specs, sanitizer_specs, rules)?;

    let registry = PluginRegistry::with_v1_plugins();
    let pool = ParserPool::new(&registry);
    let mut files = HashMap::new();
    let mut defs_by_file: HashMap<FileId, Vec<FunctionNode>> = HashMap::new();

    for file in graph.files.values().filter(|f| f.language == "python") {
        let source = fs::read(&file.path).with_context(|| {
            format!("reading {} for taint analysis", file.path.display())
        })?;
        let parsed = pool
            .parse_file("python", Some(&file.path), &source)
            .with_context(|| {
                format!("parsing {} for taint analysis", file.path.display())
            })?;
        let mut defs = Vec::new();
        collect_functions(parsed.tree.root_node(), &source, None, None, &mut defs);
        defs_by_file.insert(file.id, defs);
        files.insert(
            file.id,
            ParsedFile {
                path: file.path.display().to_string(),
                source,
                tree: parsed.tree,
            },
        );
    }

    let mut functions = HashMap::new();
    let mut parents = HashMap::new();
    for callable in graph
        .callables
        .values()
        .filter(|c| c.language == "python" && !c.synthetic)
    {
        let Some(defs) = defs_by_file.get(&callable.file) else {
            continue;
        };
        let best = defs
            .iter()
            .filter(|d| d.name == callable.simple_name)
            .filter(|d| {
                let c_start = callable.start_byte as usize;
                let c_end = callable.end_byte as usize;
                (c_start <= d.start && d.end <= c_end)
                    || (d.start <= c_start && c_end <= d.end)
            })
            .min_by_key(|d| d.end.saturating_sub(d.start));
        if let Some(def) = best {
            if let Some(parent) = def.parent {
                parents.insert(callable.id, (callable.file, parent));
            }
            functions.insert(
                callable.id,
                Function {
                    id: callable.id,
                    file: callable.file,
                    start: def.start,
                    end: def.end,
                    params: def.specs.iter().map(|spec| spec.name.clone()).collect(),
                    specs: def.specs.clone(),
                    decorators: def.decorators.clone(),
                    class: def.class.clone(),
                    parent: None,
                    stub: def.stub,
                },
            );
        }
    }
    let by_span: HashMap<(FileId, usize, usize), CallableId> = functions
        .values()
        .map(|function: &Function| {
            ((function.file, function.start, function.end), function.id)
        })
        .collect();
    for (id, (file, (start, end))) in parents {
        let parent = by_span.get(&(file, start, end)).copied();
        if let Some(function) = functions.get_mut(&id) {
            function.parent = parent;
        }
    }

    let mut edges_by_caller = edge_index(graph);
    let dynamic_stats = augment_dynamic_edges(
        graph,
        &files,
        &functions,
        &|name| rules.is_sink_callable(name),
        &mut edges_by_caller,
    );
    let outcome = engine::run(graph, &files, &functions, &edges_by_caller, &rules);

    let truncations: Vec<TaintTruncation> = engine::take_cap_events()
        .into_iter()
        .zip(engine::CAPS)
        .filter(|(events, _)| *events > 0)
        .map(|(events, (cap, lossy))| TaintTruncation { cap, lossy, events })
        .collect();
    let lossy = truncations.iter().any(|truncation| truncation.lossy);
    let mut limitations = vec![
        "Python only in cgg.taint.v1",
        "control-flow reachability is not path-sensitive",
        "access paths are bounded to three segments and widen beyond that depth",
        "unknown external calls conservatively propagate argument taint to their return",
        "dynamic Python method fan-out is capped at 64 candidate methods per call site",
        "closures, decorators and higher-order calls are inlined at most three levels deep",
    ];
    if truncations.iter().any(|truncation| !truncation.lossy) {
        limitations.insert(
            0,
            "IMPRECISE: bounded abstractions merged facts under coarser keys (see stats.truncations), so findings may be spurious",
        );
    }
    if lossy {
        limitations.insert(
            0,
            "INCOMPLETE: bounded abstractions dropped facts (see stats.truncations), so flows may be missing",
        );
    }
    if !outcome.converged {
        limitations.insert(
            0,
            "INCOMPLETE: the fixed point ran out of its pass budget, so flows may be missing",
        );
    }
    Ok(TaintReport {
        schema: "cgg.taint.v1",
        language: "python",
        findings: outcome.findings,
        stats: TaintStats {
            python_callables: functions.len(),
            sliced_callables: outcome.sliced_callables,
            parsed_files: files.len(),
            iterations: outcome.iterations,
            converged: outcome.converged,
            complete: outcome.converged && !lossy,
            truncations,
            registrar_specs: dynamic_stats.registrar_specs,
            registered_callables: dynamic_stats.registered_callables,
            registry_returning_callables: dynamic_stats.registry_returning_callables,
            propagated_registry_aliases: dynamic_stats.propagated_registry_aliases,
            inferred_registry_edges: dynamic_stats.inferred_registry_edges,
            inferred_method_edges: dynamic_stats.inferred_method_edges,
            inferred_dispatch_edges: dynamic_stats.inferred_dispatch_edges,
        },
        limitations,
    })
}

fn collect_functions(
    node: Node<'_>,
    source: &[u8],
    class: Option<&str>,
    parent: Option<(usize, usize)>,
    out: &mut Vec<FunctionNode>,
) {
    match node.kind() {
        "function_definition" | "lambda" => {
            let is_def = node.kind() == "function_definition";
            let name = if is_def {
                node.child_by_field_name("name")
                    .and_then(|name| name.utf8_text(source).ok())
                    .unwrap_or("")
                    .to_string()
            } else {
                node.parent()
                    .and_then(|parent| parent.child_by_field_name("left"))
                    .and_then(|left| left.utf8_text(source).ok())
                    .unwrap_or("<lambda>")
                    .to_string()
            };
            let specs = node
                .child_by_field_name("parameters")
                .map(|parameters| param_specs(parameters, source))
                .unwrap_or_default();
            let decorators = node
                .parent()
                .filter(|parent| parent.kind() == "decorated_definition")
                .map(|parent| {
                    let mut cursor = parent.walk();
                    parent
                        .named_children(&mut cursor)
                        .filter(|child| child.kind() == "decorator")
                        .filter_map(|decorator| {
                            let expression = decorator.named_child(0)?;
                            Some(Decorator {
                                text: expression
                                    .utf8_text(source)
                                    .ok()?
                                    .replace(char::is_whitespace, ""),
                                start: expression.start_byte(),
                                end: expression.end_byte(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let stub = is_def
                && node
                    .child_by_field_name("body")
                    .is_some_and(|body| is_stub_body(body));
            let span = (node.start_byte(), node.end_byte());
            out.push(FunctionNode {
                start: span.0,
                end: span.1,
                name,
                specs,
                decorators,
                class: if is_def {
                    class.map(str::to_string)
                } else {
                    None
                },
                parent,
                stub,
            });
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_functions(child, source, None, Some(span), out);
            }
        }
        "class_definition" => {
            let name = node
                .child_by_field_name("name")
                .and_then(|name| name.utf8_text(source).ok());
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_functions(child, source, name, parent, out);
            }
        }
        _ => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_functions(child, source, class, parent, out);
            }
        }
    }
}

/// A body of only `...` (optionally after a docstring) declares a stub whose
/// behaviour is unknown, so callers apply the obscure argument-to-return rule.
fn is_stub_body(body: Node<'_>) -> bool {
    let mut cursor = body.walk();
    let statements: Vec<_> = body
        .named_children(&mut cursor)
        .filter(|statement| statement.kind() != "comment")
        .collect();
    let is_expression = |statement: &Node<'_>, kind: &str| {
        statement.kind() == "expression_statement"
            && statement.named_child_count() == 1
            && statement
                .named_child(0)
                .is_some_and(|child| child.kind() == kind)
    };
    match statements.as_slice() {
        [only] => is_expression(only, "ellipsis"),
        [doc, only] => is_expression(doc, "string") && is_expression(only, "ellipsis"),
        _ => false,
    }
}

fn param_specs(parameters: Node<'_>, source: &[u8]) -> Vec<ParamSpec> {
    let mut cursor = parameters.walk();
    parameters
        .named_children(&mut cursor)
        .filter_map(|parameter| param_spec(parameter, source))
        .collect()
}

fn param_spec(node: Node<'_>, source: &[u8]) -> Option<ParamSpec> {
    let text = |node: Node<'_>| node.utf8_text(source).ok().map(str::to_string);
    let spec = |name: String, kind: ParamKind| ParamSpec {
        name,
        kind,
        default: None,
        annotation: None,
    };
    match node.kind() {
        "identifier" => Some(spec(text(node)?, ParamKind::Normal)),
        "typed_parameter" => {
            let mut parameter = param_spec(node.named_child(0)?, source)?;
            parameter.annotation = node.child_by_field_name("type").and_then(text);
            Some(parameter)
        }
        "default_parameter" | "typed_default_parameter" => Some(ParamSpec {
            name: node.child_by_field_name("name").and_then(text)?,
            kind: ParamKind::Normal,
            default: node
                .child_by_field_name("value")
                .map(|value| (value.start_byte(), value.end_byte())),
            annotation: node.child_by_field_name("type").and_then(text),
        }),
        "list_splat_pattern" => {
            Some(spec(text(node.named_child(0)?)?, ParamKind::VarArgs))
        }
        "dictionary_splat_pattern" => {
            Some(spec(text(node.named_child(0)?)?, ParamKind::KwArgs))
        }
        _ => None,
    }
}

fn edge_index(graph: &Graph) -> HashMap<CallableId, Vec<(u32, CallableId)>> {
    let mut by_caller: HashMap<CallableId, Vec<(u32, CallableId)>> = HashMap::new();
    for edge in &graph.edges {
        if edge.site_byte > 0 {
            by_caller
                .entry(edge.src)
                .or_default()
                .push((edge.site_byte, edge.dst));
        }
    }
    by_caller
}

fn access_key(node: Node<'_>, source: &[u8]) -> Option<String> {
    fn collect(
        node: Node<'_>,
        source: &[u8],
        segments: &mut Vec<String>,
    ) -> Option<String> {
        match node.kind() {
            "identifier" => node.utf8_text(source).ok().map(str::to_string),
            "attribute" => {
                let object = node.child_by_field_name("object")?;
                let root = collect(object, source, segments)?;
                let attribute = node
                    .child_by_field_name("attribute")
                    .and_then(|attribute| attribute.utf8_text(source).ok())?;
                if segments.len() < 3 {
                    segments.push(format!(".{attribute}"));
                } else if segments.last().is_none_or(|segment| segment != ".*") {
                    segments.push(".*".to_string());
                }
                Some(root)
            }
            "subscript" => {
                let object = node.child_by_field_name("value")?;
                let root = collect(object, source, segments)?;
                let index = node
                    .child_by_field_name("subscript")
                    .and_then(|index| index.utf8_text(source).ok())
                    .and_then(|index| {
                        let quoted = index.len() >= 2
                            && ((index.starts_with('"') && index.ends_with('"'))
                                || (index.starts_with('\'') && index.ends_with('\'')));
                        if quoted {
                            Some(format!("\"{}\"", &index[1..index.len() - 1]))
                        } else if !index.is_empty()
                            && index.chars().all(|character| character.is_ascii_digit())
                        {
                            Some(index.to_string())
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| "*".to_string());
                if segments.len() < 3 {
                    segments.push(format!("[{index}]"));
                } else if segments.last().is_none_or(|segment| segment != ".*") {
                    segments.push(".*".to_string());
                }
                Some(root)
            }
            _ => None,
        }
    }

    let mut segments = Vec::new();
    let root = collect(node, source, &mut segments)?;
    Some(format!("{root}{}", segments.concat()))
}

fn access_root_and_suffix(key: &str) -> (&str, &str) {
    let boundary = key.find(['.', '[']).unwrap_or(key.len());
    key.split_at(boundary)
}

/// Value nodes of a call's arguments, keyword arguments included.
fn call_arguments(call: Node<'_>) -> Vec<Node<'_>> {
    let Some(arguments) = call.child_by_field_name("arguments") else {
        return Vec::new();
    };
    let mut cursor = arguments.walk();
    arguments
        .named_children(&mut cursor)
        .filter_map(|arg| {
            if arg.kind() == "keyword_argument" {
                arg.child_by_field_name("value")
            } else {
                Some(arg)
            }
        })
        .collect()
}

/// Parameters recovered from a callable's signature hint, for callables whose
/// body cgg did not parse (externals and stubs).
fn signature_specs(callable: &cgg_core::graph::CallableNode) -> Vec<ParamSpec> {
    let Some(open) = callable.signature_hint.find('(') else {
        return Vec::new();
    };
    let mut depth = 0usize;
    let mut current = String::new();
    let mut parts = Vec::new();
    for character in callable.signature_hint[open + 1..].chars() {
        match character {
            '(' | '[' | '{' => {
                depth += 1;
                current.push(character);
            }
            ')' if depth == 0 => break,
            ')' | ']' | '}' => {
                depth = depth.saturating_sub(1);
                current.push(character);
            }
            ',' if depth == 0 => parts.push(std::mem::take(&mut current)),
            _ => current.push(character),
        }
    }
    parts.push(current);
    parts
        .iter()
        .filter_map(|raw| {
            let raw = raw.trim();
            let (kind, rest) = if let Some(rest) = raw.strip_prefix("**") {
                (ParamKind::KwArgs, rest)
            } else if let Some(rest) = raw.strip_prefix('*') {
                (ParamKind::VarArgs, rest)
            } else {
                (ParamKind::Normal, raw)
            };
            let name = rest.split(['=', ':']).next().unwrap_or(rest).trim();
            (!name.is_empty() && name != "/").then(|| ParamSpec {
                name: name.to_string(),
                kind,
                default: None,
                annotation: None,
            })
        })
        .collect()
}

fn call_targets(call: Node<'_>, edges: &[(u32, CallableId)]) -> Vec<CallableId> {
    let callee_span = call
        .child_by_field_name("function")
        .map(|node| node.start_byte()..node.end_byte())
        .unwrap_or_else(|| call.start_byte()..call.end_byte());
    let mut out = Vec::new();
    for (_, target) in edges.iter().filter(|(site, _)| {
        callee_span.start <= *site as usize && (*site as usize) < callee_span.end
    }) {
        if !out.contains(target) {
            out.push(*target);
        }
    }
    // No name-only fallback. A same-named external call such as
    // `md.markdown(...)` inside the local `markdown` function is not a
    // recursive internal call. If cgg did not resolve an edge at this exact
    // callee span, the evaluator applies its conservative external TITO rule.
    out
}
fn augment_dynamic_edges(
    graph: &Graph,
    files: &HashMap<FileId, ParsedFile>,
    functions: &HashMap<CallableId, Function>,
    is_sink: &dyn Fn(&str) -> bool,
    edges: &mut HashMap<CallableId, Vec<(u32, CallableId)>>,
) -> DynamicEdgeStats {
    let mut registrar_specs = Vec::new();
    for function in functions.values() {
        let Some(file) = files.get(&function.file) else {
            continue;
        };
        let Some(node) = exact_node(&file.tree, function.start, function.end) else {
            continue;
        };
        let registrar = graph.callables[&function.id].simple_name.clone();
        scan_local_nodes(node, |candidate| {
            if candidate.kind() != "assignment" {
                return;
            }
            let (Some(left), Some(right)) = (
                candidate.child_by_field_name("left"),
                candidate.child_by_field_name("right"),
            ) else {
                return;
            };
            let Some(registry) = registry_name(left, &file.source) else {
                return;
            };
            for (slot, value) in value_slots(right) {
                let Ok(name) = value.utf8_text(&file.source) else {
                    continue;
                };
                let Some(parameter) = function.params.iter().position(|p| p == name)
                else {
                    continue;
                };
                registrar_specs.push(RegistrarSpec {
                    registrar: registrar.clone(),
                    registry: registry.clone(),
                    parameter,
                    slot,
                    offset: usize::from(
                        function.params.first().is_some_and(|first| {
                            matches!(first.as_str(), "self" | "cls")
                        }),
                    ),
                });
            }
        });
    }
    registrar_specs.sort_by(|a, b| {
        (&a.registrar, &a.registry, a.parameter, a.slot, a.offset).cmp(&(
            &b.registrar,
            &b.registry,
            b.parameter,
            b.slot,
            b.offset,
        ))
    });

    let mut registry_targets: HashMap<(String, usize), Vec<CallableId>> = HashMap::new();
    for file in files.values() {
        scan_all_calls(file.tree.root_node(), |call| {
            let Some(callee) = call.child_by_field_name("function") else {
                return;
            };
            let Ok(written) = callee.utf8_text(&file.source) else {
                return;
            };
            let written = written.replace(char::is_whitespace, "");
            let leaf = written.rsplit('.').next().unwrap_or(&written);
            let arguments = call_arguments(call);
            for spec in registrar_specs.iter().filter(|spec| spec.registrar == leaf) {
                let Some(argument_index) = spec.parameter.checked_sub(spec.offset) else {
                    continue;
                };
                let Some(argument) = arguments.get(argument_index) else {
                    continue;
                };
                let Ok(reference) = argument.utf8_text(&file.source) else {
                    continue;
                };
                let targets = reference_targets(graph, reference);
                let entry = registry_targets
                    .entry((spec.registry.clone(), spec.slot))
                    .or_default();
                for target in targets {
                    if !entry.contains(&target) {
                        entry.push(target);
                    }
                }
            }
        });
    }

    let base_edges = edges.clone();
    let mut additions = Vec::new();
    let mut registry_additions = HashSet::new();
    let mut method_additions = HashSet::new();
    let mut methods_by_name: HashMap<&str, Vec<CallableId>> = HashMap::new();
    for callable in graph.callables.values().filter(|callable| {
        callable.language == "python"
            && !callable.synthetic
            && callable.kind == CallableKind::Method
    }) {
        methods_by_name
            .entry(callable.simple_name.as_str())
            .or_default()
            .push(callable.id);
    }

    let mut direct_aliases = HashMap::new();
    for function in functions.values() {
        let Some(file) = files.get(&function.file) else {
            continue;
        };
        let Some(node) = exact_node(&file.tree, function.start, function.end) else {
            continue;
        };
        direct_aliases.insert(function.id, direct_registry_aliases(node, &file.source));
    }

    let mut registry_returns: HashMap<CallableId, Vec<(String, usize)>> = HashMap::new();
    for function in functions.values() {
        let Some(file) = files.get(&function.file) else {
            continue;
        };
        let Some(node) = exact_node(&file.tree, function.start, function.end) else {
            continue;
        };
        let Some(aliases) = direct_aliases.get(&function.id) else {
            continue;
        };
        scan_local_nodes(node, |candidate| {
            if candidate.kind() != "return_statement" {
                return;
            }
            let Some(value) = first_named(candidate) else {
                return;
            };
            if value.kind() != "call" {
                return;
            }
            let Some(callee) = value.child_by_field_name("function") else {
                return;
            };
            if callee.kind() != "identifier" {
                return;
            }
            let Ok(name) = callee.utf8_text(&file.source) else {
                return;
            };
            let entry = registry_returns.entry(function.id).or_default();
            for registry in aliases.get(name).into_iter().flatten() {
                if !entry.contains(registry) {
                    entry.push(registry.clone());
                }
            }
        });
    }
    let mut propagated_registry_aliases = HashSet::new();

    for function in functions.values() {
        let Some(file) = files.get(&function.file) else {
            continue;
        };
        let Some(node) = exact_node(&file.tree, function.start, function.end) else {
            continue;
        };
        let mut aliases = direct_aliases
            .get(&function.id)
            .cloned()
            .unwrap_or_default();
        scan_local_nodes(node, |candidate| {
            if candidate.kind() != "assignment" {
                return;
            }
            let (Some(left), Some(right)) = (
                candidate.child_by_field_name("left"),
                candidate.child_by_field_name("right"),
            ) else {
                return;
            };
            if right.kind() != "call" {
                return;
            }
            let targets = call_targets(
                right,
                base_edges
                    .get(&function.id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
            );
            for target in targets {
                for registry in registry_returns.get(&target).into_iter().flatten() {
                    for (_, name) in binding_slots(left, &file.source) {
                        let entry = aliases.entry(name.clone()).or_default();
                        if !entry.contains(registry) {
                            propagated_registry_aliases.insert((
                                function.id,
                                name,
                                registry.0.clone(),
                                registry.1,
                            ));
                            entry.push(registry.clone());
                        }
                    }
                }
            }
        });

        scan_calls(node, |call| {
            let Some(callee) = call.child_by_field_name("function") else {
                return;
            };
            let site = callee.start_byte() as u32;
            if callee.kind() == "identifier" {
                let Ok(name) = callee.utf8_text(&file.source) else {
                    return;
                };
                let Some(registries) = aliases.get(name) else {
                    return;
                };
                // A resolved name-only edge can point at an unrelated
                // callable. Registry provenance is stronger evidence for a
                // local variable loaded from a callable-valued mapping.
                for (registry, slot) in registries {
                    for target in registry_targets
                        .get(&(registry.clone(), *slot))
                        .into_iter()
                        .flatten()
                    {
                        let edge = (function.id, site, *target);
                        registry_additions.insert(edge);
                        additions.push(edge);
                    }
                }
                return;
            }
            if !call_targets(
                call,
                base_edges
                    .get(&function.id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
            )
            .is_empty()
            {
                return;
            }
            if callee.kind() != "attribute" {
                return;
            }
            let method = callee
                .child_by_field_name("attribute")
                .and_then(|attribute| attribute.utf8_text(&file.source).ok())
                .or_else(|| {
                    callee
                        .utf8_text(&file.source)
                        .ok()
                        .and_then(|text| text.rsplit('.').next())
                });
            let Some(candidates) = method.and_then(|name| methods_by_name.get(name))
            else {
                return;
            };
            if candidates.len() > MAX_DYNAMIC_TARGETS {
                engine::note(engine::Cap::DynamicTargets);
            } else {
                let receiver_is_registry = callee
                    .child_by_field_name("object")
                    .filter(|receiver| receiver.kind() == "identifier")
                    .and_then(|receiver| receiver.utf8_text(&file.source).ok())
                    .is_some_and(|receiver| aliases.contains_key(receiver));
                for target in candidates {
                    let is_selected_sink = graph
                        .callables
                        .get(target)
                        .is_some_and(|callable| is_sink(&callable.qualified_name));
                    if candidates.len() > 1 && is_selected_sink && !receiver_is_registry {
                        continue;
                    }
                    let edge = (function.id, site, *target);
                    method_additions.insert(edge);
                    additions.push(edge);
                }
            }
        });
    }

    additions.sort_unstable();
    additions.dedup();
    let inferred_dispatch_edges = additions.len();
    for (caller, site, target) in additions {
        let outgoing = edges.entry(caller).or_default();
        if !outgoing.iter().any(|(existing_site, existing_target)| {
            *existing_site == site && *existing_target == target
        }) {
            outgoing.push((site, target));
        }
    }
    DynamicEdgeStats {
        registrar_specs: registrar_specs.len(),
        registered_callables: registry_targets.values().map(Vec::len).sum(),
        registry_returning_callables: registry_returns.len(),
        propagated_registry_aliases: propagated_registry_aliases.len(),
        inferred_registry_edges: registry_additions.len(),
        inferred_method_edges: method_additions.len(),
        inferred_dispatch_edges,
    }
}

fn registry_name(node: Node<'_>, source: &[u8]) -> Option<String> {
    if node.kind() != "subscript" {
        return None;
    }
    let text = node.utf8_text(source).ok()?;
    let base = text.split('[').next()?.trim();
    let name = base.rsplit('.').next()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn direct_registry_aliases(
    node: Node<'_>,
    source: &[u8],
) -> HashMap<String, Vec<(String, usize)>> {
    let mut aliases = HashMap::new();
    scan_local_nodes(node, |candidate| {
        if candidate.kind() != "assignment" {
            return;
        }
        let (Some(left), Some(right)) = (
            candidate.child_by_field_name("left"),
            candidate.child_by_field_name("right"),
        ) else {
            return;
        };
        let Some(registry) = registry_name(right, source) else {
            return;
        };
        for (slot, name) in binding_slots(left, source) {
            let entry = aliases.entry(name).or_insert_with(Vec::new);
            let value = (registry.clone(), slot);
            if !entry.contains(&value) {
                entry.push(value);
            }
        }
    });
    aliases
}

fn value_slots(node: Node<'_>) -> Vec<(usize, Node<'_>)> {
    if matches!(
        node.kind(),
        "expression_list" | "tuple" | "list" | "pattern_list"
    ) {
        let mut cursor = node.walk();
        node.named_children(&mut cursor).enumerate().collect()
    } else {
        vec![(0, node)]
    }
}

fn binding_slots(node: Node<'_>, source: &[u8]) -> Vec<(usize, String)> {
    value_slots(node)
        .into_iter()
        .filter_map(|(slot, value)| {
            (value.kind() == "identifier")
                .then(|| value.utf8_text(source).ok().map(str::to_string))
                .flatten()
                .map(|name| (slot, name))
        })
        .collect()
}

fn reference_targets(graph: &Graph, reference: &str) -> Vec<CallableId> {
    let reference = reference.replace(char::is_whitespace, "");
    let suffix = format!(".{reference}");
    let callables = || {
        graph
            .callables
            .values()
            .filter(|callable| callable.language == "python" && !callable.synthetic)
    };
    let mut targets: Vec<_> = callables()
        .filter(|callable| {
            callable.qualified_name == reference
                || callable.qualified_name.ends_with(&suffix)
        })
        .map(|callable| callable.id)
        .collect();
    if targets.is_empty()
        && let Some((owner, method)) = reference.rsplit_once('.')
        && owner
            .rsplit('.')
            .next()
            .is_some_and(|name| name.starts_with(char::is_uppercase))
    {
        // Python permits `Derived.inherited_method` even though the callable
        // declaration belongs to `Base`. Resolve the method leaf only after
        // the exact class-qualified lookup failed.
        targets.extend(
            callables()
                .filter(|callable| {
                    callable.kind == CallableKind::Method
                        && callable.simple_name == method
                })
                .map(|callable| callable.id),
        );
    } else if targets.is_empty() && !reference.contains('.') {
        targets.extend(
            callables()
                .filter(|callable| callable.simple_name == reference)
                .map(|callable| callable.id),
        );
    }
    targets.sort_unstable();
    targets.dedup();
    if targets.len() > MAX_DYNAMIC_TARGETS {
        engine::note(engine::Cap::DynamicTargets);
        Vec::new()
    } else {
        targets
    }
}

fn scan_local_nodes(node: Node<'_>, mut visit: impl FnMut(Node<'_>)) {
    fn walk(node: Node<'_>, visit: &mut dyn FnMut(Node<'_>), root: bool) {
        if !root
            && matches!(
                node.kind(),
                "function_definition" | "class_definition" | "lambda"
            )
        {
            return;
        }
        visit(node);
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            walk(child, visit, false);
        }
    }
    walk(node, &mut visit, true);
}

fn scan_all_calls(node: Node<'_>, mut visit: impl FnMut(Node<'_>)) {
    fn walk(node: Node<'_>, visit: &mut dyn FnMut(Node<'_>)) {
        if node.kind() == "call" {
            visit(node);
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            walk(child, visit);
        }
    }
    walk(node, &mut visit);
}

fn scan_calls(node: Node<'_>, mut visit: impl FnMut(Node<'_>)) {
    fn walk(node: Node<'_>, visit: &mut dyn FnMut(Node<'_>), root: bool) {
        if !root
            && matches!(
                node.kind(),
                "function_definition" | "class_definition" | "lambda"
            )
        {
            return;
        }
        if node.kind() == "call" {
            visit(node);
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            walk(child, visit, false);
        }
    }
    walk(node, &mut visit, true);
}

fn exact_node(tree: &Tree, start: usize, end: usize) -> Option<Node<'_>> {
    let node = tree.root_node().descendant_for_byte_range(start, end)?;
    if matches!(node.kind(), "function_definition" | "lambda")
        && node.start_byte() == start
        && node.end_byte() == end
    {
        Some(node)
    } else {
        find_exact(node, start, end)
    }
}

fn find_exact(node: Node<'_>, start: usize, end: usize) -> Option<Node<'_>> {
    if matches!(node.kind(), "function_definition" | "lambda")
        && node.start_byte() == start
        && node.end_byte() == end
    {
        return Some(node);
    }
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find_map(|child| find_exact(child, start, end))
}

fn first_named(node: Node<'_>) -> Option<Node<'_>> {
    node.named_child(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selector_ports_are_unambiguous() {
        assert_eq!(
            Selector::parse("input@#1", true).unwrap().port,
            Port::Index(1)
        );
        assert_eq!(
            Selector::parse("sink@data", false).unwrap().port,
            Port::Name("data".into())
        );
        assert_eq!(
            Selector::parse("mail@host:25", false).unwrap().port,
            Port::Any
        );
        let global = Selector::parse("global:(^|\\.)secret$", true).unwrap();
        assert!(global.matches_global("module.secret"));
        assert!(!global.matches(["module.secret"]));
        assert_eq!(
            SanitizerSelector::parse("clean@value").unwrap().port,
            Port::Name("value".into())
        );
        for malformed in ["sink$@#no", "sink@#-1", "sink@#"] {
            assert!(Selector::parse(malformed, false).is_err(), "{malformed}");
            assert!(SanitizerSelector::parse(malformed).is_err(), "{malformed}");
        }
        assert!(Selector::parse("source@*", true).is_err());
        assert_eq!(Selector::parse("sink@*", false).unwrap().port, Port::Any);
    }
}
