//! Kivy KV plugin — event bindings as callables, Python-like calls as refs.
//!
//! `.kv` files are markup: a rule `<FacingWizardPopup>:` (or a root widget)
//! describes a widget tree, and `on_release: root.generate_program()` is a
//! real call from that binding into Python. The grammar (vendored
//! `tree-sitter-kivy`) treats expressions as a flat mix of identifiers,
//! dots and parenthesized argument lists, so a call is `ident (. ident)* ( )`.
//!
//! Each property whose expression (or indented event-suite body)
//! contains at least one call becomes a definition
//! (`FacingWizardPopup.on_release:42`) spanning that property.
//! `app.root.foo()` is a linker sentinel for the widget `App.build()`
//! returns. The kv→python linker in `cgg-resolve::ffi` binds the refs
//! to Python methods. See `vendor/kivy/PROVENANCE.md`.

use std::collections::HashMap;
use std::path::Path;

use cgg_core::{DefRecord, DefVariant, FileFacts, RefRecord, Vis, ids::FileId};
use tree_sitter::{Node, Tree};
use tree_sitter_language::LanguageFn;

use crate::LanguagePlugin;

unsafe extern "C" {
    fn tree_sitter_kivy() -> *const ();
}
/// Raw binding to the vendored Kivy grammar's C entry point.
const KIVY_LANGUAGE: LanguageFn = unsafe { LanguageFn::from_raw(tree_sitter_kivy) };

/// Python/KV names that look like calls (`dp(12)`, `str(x)`) but are not
/// user methods we should try to resolve into the Python graph.
const SKIP_CALLEES: &[&str] = &[
    "dp",
    "sp",
    "pt",
    "mm",
    "cm",
    "inch",
    "rgb",
    "rgba",
    "str",
    "int",
    "float",
    "len",
    "min",
    "max",
    "abs",
    "bool",
    "list",
    "dict",
    "tuple",
    "range",
    "enumerate",
    "zip",
    "print",
    "super",
    "property",
    "hex",
    "ord",
    "chr",
    "round",
    "sum",
    "sorted",
    "reversed",
    "any",
    "all",
];

#[derive(Debug)]
pub struct KivyPlugin;

impl LanguagePlugin for KivyPlugin {
    fn id(&self) -> &'static str {
        "kivy"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".kv"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &[]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        KIVY_LANGUAGE.into()
    }
    fn max_line_bytes(&self) -> Option<usize> {
        Some(32_768)
    }

    fn extract(
        &self,
        _ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "kivy");
        let file_class = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| s.starts_with(|c: char| c.is_ascii_uppercase() || c == '_'))
            .unwrap_or("")
            .to_string();
        let names = KvNames::new(source);
        for (class, bases) in &names.dynamic {
            facts.classes.push(cgg_core::ClassDecl {
                class_qn: class.clone(),
                base_types: bases.clone(),
                line: 0,
            });
        }
        let source = &KvSource::new(source);
        let mut w = KivyWalker {
            source,
            facts: &mut facts,
            rule_stack: Vec::new(),
            widget_stack: Vec::new(),
            file_class,
            root_widget: String::new(),
            last_event_def: None,
            names: &names,
            sites: Default::default(),
        };
        w.walk(tree.root_node(), [None, None]);
        drop(w);
        harvest_unparsed_rule_calls(&mut facts, source, &names);
        facts
    }
}

/// The file's bytes, with where its lines end.
struct KvSource<'a> {
    bytes: &'a [u8],
    newlines: Vec<usize>,
}

impl<'a> KvSource<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        let newlines = bytes.iter().enumerate();
        let newlines = newlines.filter(|(_, b)| **b == b'\n').map(|(i, _)| i);
        KvSource {
            bytes,
            newlines: newlines.collect(),
        }
    }
}

impl std::ops::Deref for KvSource<'_> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        self.bytes
    }
}

struct KivyWalker<'a> {
    source: &'a KvSource<'a>,
    facts: &'a mut FileFacts,
    /// Enclosing `<ClassName>:` rules, innermost last; `<A, B>:` is `A,B`.
    rule_stack: Vec<String>,
    /// Enclosing widget class names (`Button`, `BoxLayout`, …).
    widget_stack: Vec<String>,
    file_class: String,
    /// First top-level widget, used when there is no `<Rule>`.
    root_widget: String,
    /// Index of the last `on_*` event definition in the same widget.
    /// Non-event property refs are enclosed by this def so the FFI
    /// linker sees them as part of the event binding.
    last_event_def: Option<usize>,
    names: &'a KvNames,
    /// Where the references recorded so far are.
    sites: std::collections::HashSet<u32>,
}

impl<'a> KivyWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source.bytes).unwrap_or("")
    }

    fn owner_class(&self) -> String {
        if let Some(r) = self.rule_stack.last() {
            return r.clone();
        }
        if !self.file_class.is_empty() {
            return self.file_class.clone();
        }
        self.root_widget.clone()
    }

    /// `up`: the parent of `node`, and that one's (`Node::parent` searches
    /// from the root).
    fn walk(&mut self, node: Node, up: [Option<Node>; 2]) {
        match node.kind() {
            "rule" => {
                if let Some(sel) = first_named_child_of_kind(node, "selector")
                    && let Some(name_n) = sel.child_by_field_name("name")
                {
                    let mut name = self.text(name_n).to_string();
                    let line = &self.source[node.start_byte()..];
                    if let Some(sel) = kv_selector(line) {
                        name = sel.joined();
                    }
                    if !name.is_empty() {
                        let saved = self.last_event_def.take();
                        self.rule_stack.push(name);
                        self.walk_children(node, up);
                        self.rule_stack.pop();
                        self.last_event_def = saved;
                        return;
                    }
                }
            }
            "widget" => {
                if let Some(name_n) = node.child_by_field_name("name") {
                    let name = self.text(name_n).to_string();
                    // `if cond: foo()` / `else: bar()` are Python
                    // statements. The grammar's `:` is also a widget
                    // delimiter, so they show up as widgets named `if`
                    // / `else`. Harvest their calls; do not push them
                    // as owners.
                    if is_python_keyword(&name) {
                        self.record_anonymous_suite(node);
                        return;
                    }
                    if !name.is_empty() {
                        if self.widget_stack.is_empty()
                            && self.rule_stack.is_empty()
                            && self.root_widget.is_empty()
                        {
                            self.root_widget = name.clone();
                        }
                        self.widget_stack.push(name);
                        let saved = self.last_event_def.take();
                        self.walk_children(node, up);
                        self.last_event_def = saved;
                        self.widget_stack.pop();
                        return;
                    }
                }
            }
            "property" => {
                self.record_property(node, up);
                return;
            }
            "ERROR" => {
                // Parse recovery ejects later `<Rule>:` blocks and
                // `if cond: call()` suites to ERROR. Walk any nested
                // well-formed children first, then scan leftovers.
                self.walk_children(node, up);
                self.record_anonymous_suite(node);
                return;
            }
            _ => {}
        }
        self.walk_children(node, up);
    }

    fn walk_children(&mut self, node: Node, up: [Option<Node>; 2]) {
        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                self.walk(c.node(), [Some(node), up[0]]);
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    fn record_property(&mut self, node: Node, up: [Option<Node>; 2]) {
        let Some(inner) = first_named_child(node) else {
            return;
        };
        let Some(name_n) = inner.child_by_field_name("name") else {
            return;
        };
        let prop = self.text(name_n).trim().to_string();
        if prop.is_empty() {
            return;
        }
        let mut calls = collect_property_calls(inner, self.source);
        // `on_release: if cond: app.root.play()` is one Python line, but
        // the grammar's `:` is also the property delimiter, so `play()`
        // lands in following sibling ERROR/expression nodes. Scan those
        // too and attach them to this binding. The def span has to cover
        // the leftover so the kv→python linker still sees the refs as
        // enclosed by this binding.
        let (start, end) = property_scan_span(node, up[0], self.source);
        for extra in scan_text_calls(self.source, start, end) {
            if !calls
                .iter()
                .any(|c| c.byte == extra.byte && c.name == extra.name)
            {
                calls.push(extra);
            }
        }
        if calls.is_empty() {
            return;
        }

        let owner = self.owner_class();
        let owner = if owner.is_empty() {
            "kv".to_string()
        } else {
            owner
        };

        // Only `on_*` bindings become definitions (callable nodes).
        // Other property expressions (text: tr._('Ok'), size: dp(12))
        // emit their references attributed to the enclosing rule but
        // do not mint a node — they bloat the graph without adding
        // reachability information.  Their refs must still be enclosed
        // by a callable so the FFI linker can create edges; we extend
        // the last event binding's span to cover them.
        let is_event = prop.starts_with("on_");
        let sl = (node.start_position().row as u32) + 1;

        if is_event {
            let max_ref_byte = calls
                .iter()
                .map(|c| c.byte as usize + c.name.len() + 2)
                .max()
                .unwrap_or(end);
            let span_end = end.max(max_ref_byte);
            let end_line = line_at(self.source, span_end.saturating_sub(1).max(start));
            let el = end_line.max((node.end_position().row as u32) + 1);
            let qn = format!("{}.{prop}:{sl}", first_class(&owner));
            self.facts.definitions.push(DefRecord {
                simple_name: prop.clone(),
                qualified_name: qn,
                variant: DefVariant::InherentMethod,
                start_line: sl,
                end_line: el,
                start_byte: node.start_byte() as u32,
                end_byte: span_end as u32,
                signature_hint: format!("{prop}: …"),
                visibility: String::new(),
                vis: Vis::Public,
                attributes: vec!["kv-binding".into()],
                ..Default::default()
            });
            self.last_event_def = Some(self.facts.definitions.len() - 1);
        } else if let Some(idx) = self.last_event_def {
            // Non-event property with calls (e.g. `else: app.root.apply()`
            // parsed as a property after `on_release:`).  Extend the
            // preceding event binding's span to enclose these refs,
            // clamped to the enclosing widget/rule so spans don't leak
            // across siblings.
            let widget_end = up[1].unwrap_or(node).end_byte();
            let max_byte = calls
                .iter()
                .map(|c| c.byte as usize + c.name.len() + 2)
                .max()
                .unwrap_or(node.end_byte())
                .min(widget_end);
            let def = &mut self.facts.definitions[idx];
            if max_byte as u32 > def.end_byte {
                def.end_byte = max_byte as u32;
            }
            let el = line_at(self.source, max_byte.saturating_sub(1));
            if el > def.end_line {
                def.end_line = el;
            }
        }

        for call in calls {
            let (name, preferred) =
                self.names.target(&call, &owner, self.widget_stack.last());
            self.sites.insert(call.byte);
            self.facts.references.push(RefRecord {
                name,
                receiver_hint: call.receiver,
                site_line: call.line,
                site_byte: call.byte,
                context: preferred,
                ..Default::default()
            });
        }
    }

    /// A parse-error node or a keyword "widget" (`if`/`else`) holding
    /// Python statements the grammar could not attach to a property.
    fn record_anonymous_suite(&mut self, node: Node) {
        let mut calls = scan_text_calls(self.source, node.start_byte(), node.end_byte());
        calls.retain(|c| !self.sites.contains(&c.byte));
        if calls.is_empty() {
            return;
        }
        let owner = self.owner_class();
        let owner = if owner.is_empty() {
            "kv".to_string()
        } else {
            owner
        };
        let sl = (node.start_position().row as u32) + 1;
        let el = (node.end_position().row as u32) + 1;
        self.facts.definitions.push(DefRecord {
            simple_name: "kv_suite".into(),
            qualified_name: format!("{}.kv_suite:{sl}", first_class(&owner)),
            variant: DefVariant::InherentMethod,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: "…".into(),
            visibility: String::new(),
            vis: Vis::Public,
            attributes: vec!["kv-binding".into()],
            ..Default::default()
        });
        for call in calls {
            let (name, preferred) =
                self.names.target(&call, &owner, self.widget_stack.last());
            self.sites.insert(call.byte);
            self.facts.references.push(RefRecord {
                name,
                receiver_hint: call.receiver,
                site_line: call.line,
                site_byte: call.byte,
                context: preferred,
                ..Default::default()
            });
        }
    }
}

struct KvCall {
    name: String,
    receiver: String,
    line: u32,
    byte: u32,
}

/// The first class of a rule's selector, which names its bindings.
fn first_class(rule: &str) -> &str {
    rule.split(',').next().unwrap_or(rule)
}

/// The class names of a rule's header.
struct KvSelector {
    classes: Vec<String>,
    /// `Dyn@Base+Mixin`: a class made here, and its bases.
    dynamic: Vec<(String, Vec<String>)>,
}

impl KvSelector {
    fn joined(&self) -> String {
        self.classes.join(",")
    }
}

/// Read `<A>`, `<-A>`, `<A, B>`, `<Dyn@Base+Mixin>`, `<A,Dyn@Base>` at the
/// start of a line, followed by a `:` or the line's end.
fn kv_selector(line: &[u8]) -> Option<KvSelector> {
    let line = line.split(|&b| b == b'\n').next()?.trim_ascii();
    let inner = line.strip_prefix(b"<")?;
    let close = inner.iter().position(|&b| b == b'>')?;
    let after = inner[close + 1..].trim_ascii();
    if !(after.is_empty() || after.starts_with(b":") || after.starts_with(b"#")) {
        return None;
    }
    let inner = std::str::from_utf8(&inner[..close]).ok()?.trim();
    let name = |s: &str| {
        let s = s.trim();
        let (first, rest) = s.split_at_checked(1)?;
        (is_ident_start(first.as_bytes()[0])
            && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .then(|| s.to_string())
    };
    let mut out = KvSelector {
        classes: Vec::new(),
        dynamic: Vec::new(),
    };
    for item in inner.strip_prefix('-').unwrap_or(inner).split(',') {
        // `<.style>` and `<#id>` select no class.
        let Some((class, bases)) = item.split_once('@') else {
            out.classes.extend(name(item));
            continue;
        };
        let Some(class) = name(class) else { continue };
        out.dynamic
            .push((class.clone(), bases.split('+').filter_map(name).collect()));
        out.classes.push(class);
    }
    (!out.classes.is_empty()).then_some(out)
}

/// Names a KV file gives: imports, widget ids and dynamic classes.
#[derive(Default)]
struct KvNames {
    /// `#:import alias a.b.c`
    imports: HashMap<String, String>,
    /// An `id:` → the start of the top-level rule it is in, and the class of
    /// its widget. In file order.
    ids: HashMap<String, Vec<(usize, String)>>,
    /// Starts of the top-level rules and widgets, ascending.
    tops: Vec<usize>,
    dynamic: Vec<(String, Vec<String>)>,
}

impl KvNames {
    fn new(source: &[u8]) -> Self {
        let mut out = Self::default();
        // The headers the line is nested in: indent and class.
        let mut open: Vec<(usize, String)> = Vec::new();
        let mut at = 0;
        for raw in source.split(|&b| b == b'\n') {
            let start = at;
            at += raw.len() + 1;
            let line = raw.trim_ascii();
            if let Some(d) = line.strip_prefix(b"#:import") {
                let text = String::from_utf8_lossy(d);
                let mut words = text.split_whitespace();
                if let (Some(alias), Some(path)) = (words.next(), words.next()) {
                    out.imports.insert(alias.to_string(), path.to_string());
                }
                continue;
            }
            if line.is_empty() || line[0] == b'#' {
                continue;
            }
            let indent = raw.len() - raw.trim_ascii_start().len();
            while open.last().is_some_and(|(i, _)| *i >= indent) {
                open.pop();
            }
            if let Some(value) = line.strip_prefix(b"id:") {
                let id = String::from_utf8_lossy(value)
                    .split('#')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if let (Some((_, class)), Some(&top)) = (open.last(), out.tops.last()) {
                    out.ids.entry(id).or_default().push((top, class.clone()));
                }
                continue;
            }
            let class = if line[0] == b'<' {
                kv_selector(line).map(|s| {
                    let joined = s.joined();
                    out.dynamic.extend(s.dynamic);
                    joined
                })
            } else {
                let (name, end) = read_ident(line, 0);
                (line[0].is_ascii_uppercase()
                    && line[end..].trim_ascii().starts_with(b":"))
                .then_some(name)
            };
            if let Some(class) = class {
                if open.is_empty() {
                    out.tops.push(start);
                }
                open.push((indent, class));
            }
        }
        out
    }

    /// The class of the widget an `id` names, for a use at `byte`. Ids belong
    /// to their rule; `elsewhere` accepts the only one of the file.
    fn id_class(&self, id: &str, byte: u32, elsewhere: bool) -> Option<&str> {
        let at = self.ids.get(id)?;
        let top = self.tops.partition_point(|&t| t <= byte as usize);
        let top = self.tops[..top].last();
        let own = at.iter().find(|(t, _)| Some(t) == top);
        own.or_else(|| at.first().filter(|_| elsewhere && at.len() == 1))
            .map(|(_, class)| class.as_str())
    }

    /// The name a call means and the class or module that has it, for
    /// [`RefRecord::context`]: `A,B` for classes, `import:a.b.c` for a path a
    /// `#:import` names.
    fn target(
        &self,
        call: &KvCall,
        rule: &str,
        widget: Option<&String>,
    ) -> (String, String) {
        let recv = call.receiver.trim();
        let (first, rest) = recv.split_once('.').unwrap_or((recv, ""));
        if recv.is_empty() {
            // A bare name in KV is an import or a builtin, never a method of
            // the rule's class.
            if let Some((module, name)) = self
                .imports
                .get(&call.name)
                .and_then(|p| p.rsplit_once('.'))
            {
                return (name.to_string(), format!("import:{module}"));
            }
            return (call.name.clone(), String::new());
        }
        if let Some(path) = self.imports.get(first) {
            let dot = if rest.is_empty() { "" } else { "." };
            return (call.name.clone(), format!("import:{path}{dot}{rest}"));
        }
        let owner = if rest.is_empty() {
            self.id_class(first, call.byte, false)
        } else {
            recv.rsplit_once('.')
                .filter(|(before, _)| *before == "ids" || before.ends_with(".ids"))
                .and_then(|(before, id)| {
                    let own = matches!(before, "ids" | "root.ids" | "self.ids");
                    self.id_class(id, call.byte, !own)
                })
        };
        let owner = match owner {
            Some(class) => class.to_string(),
            None => preferred_owner(recv, rule, widget),
        };
        (call.name.clone(), owner)
    }
}

fn preferred_owner(receiver: &str, rule: &str, widget: Option<&String>) -> String {
    let recv = receiver.trim();
    if recv == "root" {
        return rule.to_string();
    }
    if recv == "self" {
        return widget.cloned().unwrap_or_else(|| rule.to_string());
    }
    if recv == "app" {
        return "App".to_string();
    }
    // `app.root.controller.estopCommand` → Controller (last real segment,
    // capitalised as a heuristic). The kv→python linker may refine this
    // through class_fields when a declared type is available.
    recv.rsplit('.')
        .find(|s| !matches!(*s, "app" | "root" | "self" | "ids" | "parent"))
        .map(|s| {
            let mut chars = s.chars();
            match chars.next() {
                Some(c) => format!("{}{}", c.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .unwrap_or_else(|| {
            if recv == "app.root" || recv.starts_with("app.") {
                "app.root".to_string()
            } else {
                String::new()
            }
        })
}

fn collect_property_calls(inner: Node, source: &KvSource) -> Vec<KvCall> {
    let ast_root = inner
        .child_by_field_name("value")
        .or_else(|| inner.child_by_field_name("body"));
    let mut calls = ast_root
        .map(|n| collect_calls(n, source))
        .unwrap_or_default();
    let scan_node = ast_root.unwrap_or(inner);
    for extra in scan_text_calls(source, scan_node.start_byte(), scan_node.end_byte()) {
        if !calls
            .iter()
            .any(|c| c.byte == extra.byte && c.name == extra.name)
        {
            calls.push(extra);
        }
    }
    calls
}

fn collect_calls(node: Node, source: &[u8]) -> Vec<KvCall> {
    let mut out = Vec::new();
    collect_calls_into(node, source, &mut out);
    out
}

fn collect_calls_into(node: Node, source: &[u8], out: &mut Vec<KvCall>) {
    if node.kind() == "expression" {
        scan_expression_parts(node, source, out);
        return;
    }
    walk_call_children(node, source, out);
}

fn walk_call_children(node: Node, source: &[u8], out: &mut Vec<KvCall>) {
    let mut c = node.walk();
    if c.goto_first_child() {
        loop {
            collect_calls_into(c.node(), source, out);
            if !c.goto_next_sibling() {
                break;
            }
        }
    }
}

/// Walk a flat KV `expression` (idents, `.`, `(…)` ) and emit calls.
fn scan_expression_parts(node: Node, source: &[u8], out: &mut Vec<KvCall>) {
    let mut path: Vec<(String, u32, u32)> = Vec::new();
    let mut last_was_dot = false;
    let mut c = node.walk();
    if !c.goto_first_child() {
        return;
    }
    loop {
        let n = c.node();
        match n.kind() {
            "identifier" => {
                let text = n.utf8_text(source).unwrap_or("").to_string();
                if is_python_keyword(&text) {
                    path.clear();
                    last_was_dot = false;
                } else {
                    let line = (n.start_position().row as u32) + 1;
                    let byte = n.start_byte() as u32;
                    if !last_was_dot || path.is_empty() {
                        path.clear();
                        if last_was_dot {
                            // A member of a value no name stands for:
                            // `f().g()`, `args[1].g()`.
                            path.push(("?".into(), line, byte));
                        }
                    }
                    path.push((text, line, byte));
                    last_was_dot = false;
                }
            }
            "punctuation" if matches!(n.utf8_text(source).unwrap_or(""), "." | ":") => {
                // `.` continues a path; `:` is a Python suite delimiter
                // (`if cond: call()`) and starts a new statement.
                if n.utf8_text(source).unwrap_or("") == "." {
                    last_was_dot = true;
                } else {
                    path.clear();
                    last_was_dot = false;
                }
            }
            "parenthesized_expression" => {
                if let Some((name, line, byte)) = path.pop()
                    && !name.is_empty()
                    && !SKIP_CALLEES.contains(&name.as_str())
                    && !is_python_keyword(&name)
                {
                    let receiver = path
                        .iter()
                        .map(|(s, _, _)| s.as_str())
                        .collect::<Vec<_>>()
                        .join(".");
                    out.push(KvCall {
                        name,
                        receiver,
                        line,
                        byte,
                    });
                }
                path.clear();
                last_was_dot = false;
                collect_calls_into(n, source, out);
            }
            "list_expression" | "dictionary_expression" | "expression" => {
                path.clear();
                last_was_dot = false;
                collect_calls_into(n, source, out);
            }
            _ => {
                path.clear();
                last_was_dot = false;
            }
        }
        if !c.goto_next_sibling() {
            break;
        }
    }
}

/// Byte-scan a KV `property_block` body. Indented `on_release:` suites
/// are Python statements (`root.apply_changes()`), which the grammar
/// classifies as a widget/property block rather than an expression, so
/// the AST walk above sees no `expression` nodes to harvest.
fn scan_text_calls(source: &KvSource, start: usize, end: usize) -> Vec<KvCall> {
    let end = end.min(source.len());
    let start = start.min(end);
    let bytes = &source[start..end];
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'"' || b == b'\'' {
            i = skip_quoted(bytes, i);
            continue;
        }
        if is_ident_start(b) {
            let mut parts: Vec<(String, usize)> = Vec::new();
            if bytes[..i].trim_ascii_end().ends_with(b".") {
                parts.push(("?".into(), i));
            }
            loop {
                let (name, next) = read_ident(bytes, i);
                parts.push((name, i));
                i = skip_ws(bytes, next);
                if i < bytes.len() && bytes[i] == b'.' {
                    i = skip_ws(bytes, i + 1);
                    continue;
                }
                break;
            }
            i = skip_ws(bytes, i);
            if i < bytes.len() && bytes[i] == b'(' {
                if let Some((name, off)) = parts.pop()
                    && !name.is_empty()
                    && !SKIP_CALLEES.contains(&name.as_str())
                    && !is_python_keyword(&name)
                {
                    let abs = start + off;
                    out.push(KvCall {
                        name,
                        receiver: parts
                            .iter()
                            .map(|(s, _)| s.as_str())
                            .collect::<Vec<_>>()
                            .join("."),
                        line: line_at(source, abs),
                        byte: abs as u32,
                    });
                }
                let args_from = i + 1;
                let args_to = matching_paren(bytes, i);
                out.extend(scan_text_calls(
                    source,
                    start + args_from,
                    start + args_to.min(bytes.len()),
                ));
                i = args_to.saturating_add(1);
                continue;
            }
            continue;
        }
        i += 1;
    }
    out
}

/// Top-level `<ClassName>:` / `<Class@Base>:` rules and the source span
/// each owns (from its selector to the next rule, or EOF).
///
/// Used when the grammar fails to wrap a later rule (an unclosed widget
/// in a large KV file turns `<ZProbePopup>:` into a tiny ERROR and the
/// body is never a `rule` node). A text pass over these spans still
/// sees `root.on_ok_pressed()`.
fn top_level_kv_rules(source: &[u8]) -> Vec<(String, usize, usize)> {
    let mut starts: Vec<(String, usize)> = Vec::new();
    let mut i = 0;
    let mut at_line = true;
    while i < source.len() {
        if source[i] == b'\n' {
            at_line = true;
            i += 1;
            continue;
        }
        if !at_line {
            i += 1;
            continue;
        }
        at_line = false;
        let mut j = i;
        while j < source.len() && matches!(source[j], b' ' | b'\t') {
            j += 1;
        }
        // Accept both `<Rule>:` and `<Rule>` (colon-less headers).
        if j < source.len()
            && source[j] == b'<'
            && let Some(sel) = kv_selector(&source[j..])
        {
            starts.push((sel.joined(), i));
        }
        i += 1;
    }
    let mut out = Vec::with_capacity(starts.len());
    for (idx, (name, start)) in starts.iter().enumerate() {
        let end = starts.get(idx + 1).map(|(_, s)| *s).unwrap_or(source.len());
        out.push((name.clone(), *start, end));
    }
    out
}

/// Fill in calls the AST walk missed, attributing them to the enclosing
/// `<Rule>:` even when that rule never became a `rule` node. Also
/// corrects `root.foo()` refs that landed on a widget owner (`BoxLayout`)
/// because the rule was recovered as ERROR.  Also mints a `kv_rule`
/// node when the rule contains existing references with no enclosing
/// definition (e.g. `text: root.get_setting(...)` — a non-event property
/// whose call was captured but has no `on_*` binding to live under).
fn harvest_unparsed_rule_calls(
    facts: &mut FileFacts,
    source: &KvSource,
    names: &KvNames,
) {
    // The first reference at each place, by index.
    let mut at_site: std::collections::HashMap<u32, usize> = Default::default();
    for (i, r) in facts.references.iter().enumerate() {
        at_site.entry(r.site_byte).or_insert(i);
    }
    // The references of the walk no definition of its holds, by place. What
    // is recorded below for one rule holds nothing of another.
    let mut spans: Vec<(u32, u32)> = facts
        .definitions
        .iter()
        .map(|d| (d.start_byte, d.end_byte))
        .collect();
    spans.sort_unstable();
    let mut unenclosed: Vec<u32> = at_site.keys().copied().collect();
    unenclosed.sort_unstable();
    let (mut next, mut covered) = (0, 0);
    unenclosed.retain(|&site| {
        while let Some((_, end)) = spans.get(next).filter(|(start, _)| *start <= site) {
            covered = covered.max(*end);
            next += 1;
        }
        site >= covered
    });
    for (rule, start, end) in top_level_kv_rules(source) {
        let calls = scan_text_calls(source, start, end);
        let mut added = false;
        for call in calls {
            let (name, preferred) = names.target(&call, &rule, None);
            if let Some(&i) = at_site.get(&call.byte) {
                let existing = &mut facts.references[i];
                if existing.context != preferred && call.receiver == "root" {
                    existing.context = preferred;
                }
                continue;
            }
            if !added {
                let sl = line_at(source, start);
                let el = line_at(source, end.saturating_sub(1).max(start));
                facts.definitions.push(DefRecord {
                    simple_name: "kv_rule".into(),
                    qualified_name: format!("{}.kv_rule:{sl}", first_class(&rule)),
                    variant: DefVariant::InherentMethod,
                    start_line: sl,
                    end_line: el,
                    start_byte: start as u32,
                    end_byte: end as u32,
                    signature_hint: "…".into(),
                    visibility: String::new(),
                    vis: Vis::Public,
                    attributes: vec!["kv-binding".into()],
                    ..Default::default()
                });
                added = true;
            }
            at_site.insert(call.byte, facts.references.len());
            facts.references.push(RefRecord {
                name,
                receiver_hint: call.receiver,
                site_line: call.line,
                site_byte: call.byte,
                context: preferred,
                ..Default::default()
            });
        }

        // Non-event property calls (text: root.get_setting(...)) were
        // captured by the AST walk but may lack an enclosing definition
        // after the on_*-only policy + span clamping.  Mint one kv_rule
        // node per rule that contains any un-enclosed reference.
        if !added {
            let start32 = start as u32;
            let end32 = end as u32;
            let first = unenclosed.partition_point(|&site| site < start32);
            let has_unenclosed = unenclosed.get(first).is_some_and(|&s| s < end32);
            if has_unenclosed {
                let sl = line_at(source, start);
                let el = line_at(source, end.saturating_sub(1).max(start));
                facts.definitions.push(DefRecord {
                    simple_name: "kv_rule".into(),
                    qualified_name: format!("{}.kv_rule:{sl}", first_class(&rule)),
                    variant: DefVariant::InherentMethod,
                    start_line: sl,
                    end_line: el,
                    start_byte: start32,
                    end_byte: end32,
                    signature_hint: "…".into(),
                    visibility: String::new(),
                    vis: Vis::Public,
                    attributes: vec!["kv-binding".into()],
                    ..Default::default()
                });
            }
        }
    }
}

/// Bytes of this property plus following leftover siblings.
///
/// Covers the grammar split `on_release: if x: foo()` where the second
/// `:` ends the property node before `foo()`. Only ERROR / expression
/// leftovers are included; the next real widget or property stops the
/// span so an earlier `text:` cannot swallow later event bindings.
fn property_scan_span(node: Node, parent: Option<Node>, source: &[u8]) -> (usize, usize) {
    let start = node.start_byte();
    let mut end = node.end_byte();
    let Some(parent) = parent else {
        return (start, end);
    };
    let mut past = false;
    let mut c = parent.walk();
    if !c.goto_first_child() {
        return (start, end);
    }
    loop {
        let n = c.node();
        if n.start_byte() == node.start_byte()
            && n.end_byte() == node.end_byte()
            && n.kind() == node.kind()
        {
            past = true;
        } else if past {
            if !is_property_continuation(n, source) {
                break;
            }
            if n.end_byte() > end {
                end = n.end_byte();
            }
        }
        if !c.goto_next_sibling() {
            break;
        }
    }
    (start, end)
}

fn is_property_continuation(n: Node, source: &[u8]) -> bool {
    match n.kind() {
        "ERROR"
        | "expression"
        | "identifier"
        | "punctuation"
        | "comment"
        | "parenthesized_expression"
        | "list_expression"
        | "dictionary_expression" => true,
        // `else:` / `elif:` are Python keywords the grammar parses as
        // widget nodes. They continue an `if:` inside the preceding
        // `on_*` property and should be covered by its span.
        "widget" => n
            .child_by_field_name("name")
            .and_then(|c| c.utf8_text(source).ok())
            .is_some_and(is_python_keyword),
        _ => !n.is_named(),
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn read_ident(bytes: &[u8], start: usize) -> (String, usize) {
    let mut i = start;
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
        i += 1;
    }
    (String::from_utf8_lossy(&bytes[start..i]).into_owned(), i)
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    i
}

fn skip_quoted(bytes: &[u8], mut i: usize) -> usize {
    let q = bytes[i];
    i += 1;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            i = i.saturating_add(2);
            continue;
        }
        i += 1;
        if b == q {
            break;
        }
    }
    i
}

fn matching_paren(bytes: &[u8], open: usize) -> usize {
    let mut depth = 0i32;
    let mut i = open;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' || b == b'\'' {
            i = skip_quoted(bytes, i);
            continue;
        }
        if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        }
        i += 1;
    }
    bytes.len()
}

fn line_at(source: &KvSource, byte: usize) -> u32 {
    1 + source.newlines.partition_point(|&nl| nl < byte) as u32
}

fn is_python_keyword(s: &str) -> bool {
    matches!(
        s,
        "if" | "else"
            | "elif"
            | "and"
            | "or"
            | "not"
            | "in"
            | "is"
            | "lambda"
            | "for"
            | "while"
            | "with"
            | "as"
            | "True"
            | "False"
            | "None"
            | "return"
            | "yield"
            | "pass"
            | "class"
            | "def"
    )
}

fn first_named_child(node: Node) -> Option<Node> {
    let mut c = node.walk();
    if c.goto_first_child() {
        loop {
            if c.node().is_named() {
                return Some(c.node());
            }
            if !c.goto_next_sibling() {
                break;
            }
        }
    }
    None
}

fn first_named_child_of_kind<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    let mut c = node.walk();
    if c.goto_first_child() {
        loop {
            if c.node().kind() == kind {
                return Some(c.node());
            }
            if !c.goto_next_sibling() {
                break;
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str, path: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&KIVY_LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        KivyPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from(path),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn a_line_is_the_newlines_before_it_and_one() {
        let text = b"\na\n\nbc\n";
        let source = KvSource::new(text);
        for at in 0..text.len() + 3 {
            let before = &text[..at.min(text.len())];
            let lines = before.iter().filter(|&&b| b == b'\n').count() as u32;
            assert_eq!(line_at(&source, at), 1 + lines, "at {at}");
        }
    }

    #[test]
    fn plugin_loads() {
        let plugin = KivyPlugin;
        assert_eq!(plugin.id(), "kivy");
        assert!(plugin.extensions().contains(&".kv"));
        let _ = plugin.ts_language();
    }

    #[test]
    fn extracts_root_method_call_from_rule() {
        let src = "\
<FacingWizardPopup>:
    Button:
        text: \"Go\"
        on_release: root.generate_program()
";
        let f = extract(src, "/tmp/FacingWizardPopup.kv");
        assert!(
            f.definitions
                .iter()
                .any(|d| d.qualified_name.contains("FacingWizardPopup.on_release")),
            "defs: {:?}",
            f.definitions
        );
        let r = f
            .references
            .iter()
            .find(|r| r.name == "generate_program")
            .expect("generate_program ref");
        assert_eq!(r.receiver_hint, "root");
        assert_eq!(r.context, "FacingWizardPopup");
    }

    #[test]
    fn extracts_ternary_with_two_calls() {
        let src = "\
<Preview>:
    Button:
        on_release: app.root.controller.estopCommand() if app.state == 'Run' else root.dismiss()
";
        let f = extract(src, "/tmp/Preview.kv");
        let names: Vec<_> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"estopCommand"), "refs: {:?}", f.references);
        assert!(names.contains(&"dismiss"), "refs: {:?}", f.references);
        let estop = f
            .references
            .iter()
            .find(|r| r.name == "estopCommand")
            .unwrap();
        assert_eq!(estop.receiver_hint, "app.root.controller");
        assert_eq!(estop.context, "Controller");
    }

    #[test]
    fn skips_metrics_helpers() {
        let src = "\
<StatusCard>:
    padding: dp(12)
    Label:
        text: \"hi\"
";
        let f = extract(src, "/tmp/StatusCard.kv");
        assert!(
            f.references.iter().all(|r| r.name != "dp"),
            "dp should not be a ref: {:?}",
            f.references
        );
        assert!(f.definitions.is_empty(), "no call → no binding def");
    }

    #[test]
    fn app_root_receiver_is_a_linker_sentinel() {
        let src = "\
<StatusBar>:
    Button:
        on_release: app.root.run_macro(1)
";
        let f = extract(src, "/tmp/StatusBar.kv");
        let r = f
            .references
            .iter()
            .find(|r| r.name == "run_macro")
            .expect("run_macro ref");
        assert_eq!(r.receiver_hint, "app.root");
        assert_eq!(r.context, "app.root");
    }

    #[test]
    fn indented_on_release_suite_extracts_each_call() {
        let src = "\
<WCSSettingsPopup>:
    Button:
        on_release:
            root.apply_changes()
            root.dismiss()
";
        let f = extract(src, "/tmp/WCSSettingsPopup.kv");
        let names: Vec<_> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(
            names.contains(&"apply_changes"),
            "apply_changes missing from indented suite: {:?}",
            f.references
        );
        assert!(
            names.contains(&"dismiss"),
            "dismiss missing from indented suite: {:?}",
            f.references
        );
        assert!(
            f.definitions
                .iter()
                .any(|d| d.qualified_name.contains("WCSSettingsPopup.on_release")),
            "defs: {:?}",
            f.definitions
        );
        let apply = f
            .references
            .iter()
            .find(|r| r.name == "apply_changes")
            .unwrap();
        assert_eq!(apply.context, "WCSSettingsPopup");
    }

    #[test]
    fn statement_if_extracts_the_call_after_the_colon() {
        let src = "\
<Makera>:
    Button:
        on_release: if root.mode == 'Run': app.root.play(app.selected_remote_filename)
";
        let f = extract(src, "/tmp/makera.kv");
        let play = f
            .references
            .iter()
            .find(|r| r.name == "play")
            .unwrap_or_else(|| {
                panic!("play missing from statement-if: {:?}", f.references)
            });
        assert_eq!(play.receiver_hint, "app.root");
        assert_eq!(play.context, "app.root");
    }

    #[test]
    fn indented_if_else_suite_extracts_both_calls() {
        let src = "\
<Makera>:
    Button:
        on_release:
            root.dismiss()
            if root.mode == 'Run': app.root.play(app.selected_remote_filename)
            else: app.root.apply()
";
        let f = extract(src, "/tmp/makera.kv");
        let names: Vec<_> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(
            names.contains(&"dismiss"),
            "dismiss missing from if/else suite: {:?}",
            f.references
        );
        assert!(
            names.contains(&"play"),
            "play missing from if/else suite: {:?}",
            f.references
        );
        assert!(
            names.contains(&"apply"),
            "apply missing from if/else suite: {:?}",
            f.references
        );
        let play = f.references.iter().find(|r| r.name == "play").unwrap();
        assert_eq!(play.receiver_hint, "app.root");
        let apply = f.references.iter().find(|r| r.name == "apply").unwrap();
        assert_eq!(apply.receiver_hint, "app.root");
    }

    #[test]
    fn nested_ternary_in_play_args_still_extracts_play_and_apply() {
        // Exact shape from carveracontroller/makera.kv (the Run/Do button).
        let src = "\
<PreviewPopup>:
    BoxLayout:
        Button:
            text: tr._('Run') if root.mode == 'Run' else tr._('Do ') + root.mode
            on_release:
                root.dismiss()
                if root.mode == 'Run': app.root.play(app.selected_remote_filename, txt_startline.text if cbx_startline.active else None)
                else: app.root.apply()
                app.root.content.transition.direction = 'right'
                app.root.content.current = 'File'
                app.root.cmd_manager.current = 'gcode_cmd_page'
";
        let f = extract(src, "/tmp/makera.kv");
        let names: Vec<_> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(
            names.contains(&"play"),
            "play missing from nested-ternary suite: {:?}",
            f.references
        );
        assert!(
            names.contains(&"apply"),
            "apply missing from nested-ternary suite: {:?}",
            f.references
        );
        let play = f.references.iter().find(|r| r.name == "play").unwrap();
        assert_eq!(play.receiver_hint, "app.root");
        assert_eq!(play.context, "app.root");
    }

    #[test]
    fn error_node_if_suite_extracts_play() {
        // Bare statement-if is recovered as ERROR, which is how large
        // KV files (makera.kv) lose `app.root.play()` from the widget
        // tree. The ERROR walker must still harvest the call.
        let src = "\
if root.mode == 'Run': app.root.play(1)
else: app.root.apply()
";
        let f = extract(src, "/tmp/makera.kv");
        let play = f
            .references
            .iter()
            .find(|r| r.name == "play")
            .unwrap_or_else(|| {
                panic!("play missing from ERROR suite: {:?}", f.references)
            });
        assert_eq!(play.receiver_hint, "app.root");
        assert_eq!(play.context, "app.root");
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "apply" && r.receiver_hint == "app.root"),
            "apply missing from ERROR suite: {:?}",
            f.references
        );
    }

    #[test]
    fn filename_class_when_no_rule() {
        let src = "\
BoxLayout:
    Button:
        on_release: root.open_popup()
";
        let f = extract(src, "/tmp/SettingSnippet.kv");
        assert!(
            f.definitions
                .iter()
                .any(|d| d.qualified_name.starts_with("SettingSnippet.on_release")),
            "defs: {:?}",
            f.definitions
        );
    }

    #[test]
    fn if_else_apply_captured_by_on_release() {
        let src = "\
Button:\n    on_release:\n        if root.mode == 'Run': app.root.play(1)\n        else: app.root.apply()\n";
        let f = extract(src, "/tmp/makera.kv");
        let ref_names: Vec<_> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(
            ref_names.contains(&"play"),
            "play should be a ref: {:?}",
            f.references
        );
        assert!(
            ref_names.contains(&"apply"),
            "apply should be a ref: {:?}",
            f.references
        );
        assert_eq!(
            f.definitions.len(),
            1,
            "only one on_* def: {:?}",
            f.definitions
        );
        assert!(
            f.definitions[0]
                .qualified_name
                .starts_with("Button.on_release"),
            "the def is on_release: {:?}",
            f.definitions
        );
        let def = &f.definitions[0];
        let apply_ref = f.references.iter().find(|r| r.name == "apply").unwrap();
        assert!(
            apply_ref.site_byte >= def.start_byte && apply_ref.site_byte < def.end_byte,
            "apply ref byte {} should be within on_release def {}..{}: refs={:?}",
            apply_ref.site_byte,
            def.start_byte,
            def.end_byte,
            f.references
        );
    }

    #[test]
    fn colonless_rule_header_parses() {
        let src = "\
<BaseChipIcon>
    adaptive_height: True
    on_release: root.handle_click()
";
        let f = extract(src, "/tmp/chip.kv");
        assert!(
            f.definitions
                .iter()
                .any(|d| d.qualified_name.contains("BaseChipIcon.on_release")),
            "colonless rule should still extract defs: {:?}",
            f.definitions
        );
        let r = f
            .references
            .iter()
            .find(|r| r.name == "handle_click")
            .expect("handle_click ref from colonless rule");
        assert_eq!(r.receiver_hint, "root");
        assert_eq!(r.context, "BaseChipIcon");
    }

    #[test]
    fn colonless_rule_with_inheritance_parses() {
        let src = "\
<MyCoolButton@Button>
    text: \"Go\"
    on_press: root.do_thing()
";
        let f = extract(src, "/tmp/cool.kv");
        assert!(
            f.definitions
                .iter()
                .any(|d| d.qualified_name.contains("MyCoolButton.on_press")),
            "colonless rule+inheritance: {:?}",
            f.definitions
        );
    }

    #[test]
    fn last_event_def_does_not_leak_across_rules() {
        let src = "\
<A>:
    Button:
        on_release: root.f()
<B>:
    Label:
        text: tr._('x')
";
        let f = extract(src, "/tmp/leak.kv");
        let on_release = f
            .definitions
            .iter()
            .find(|d| d.qualified_name.contains("A.on_release"))
            .expect("A.on_release def");
        // The on_release span must NOT extend into <B>:.
        let b_start = src.find("<B>:").unwrap() as u32;
        assert!(
            on_release.end_byte <= b_start,
            "on_release end_byte {} should be <= <B> start {}: defs={:?}",
            on_release.end_byte,
            b_start,
            f.definitions
        );
    }

    #[test]
    fn later_rule_keeps_root_calls_when_an_earlier_widget_does_not_parse() {
        let src = "\
<Broken>:
    Button:
        on_release: root.missing(
<ZProbePopup>:
    Button:
        on_release: root.on_ok_pressed()
<AutoLevelPopup>:
    Button:
        on_release: root.on_ok_pressed()
";
        let f = extract(src, "/tmp/makera.kv");
        let ok: Vec<_> = f
            .references
            .iter()
            .filter(|r| r.name == "on_ok_pressed")
            .collect();
        assert!(
            ok.iter().any(|r| r.context == "ZProbePopup"),
            "ZProbePopup.on_ok_pressed missing: {:?}",
            f.references
        );
        assert!(
            ok.iter().any(|r| r.context == "AutoLevelPopup"),
            "AutoLevelPopup.on_ok_pressed missing: {:?}",
            f.references
        );
    }

    #[test]
    fn well_formed_rule_root_call_keeps_the_rule_owner() {
        let src = "\
<OriginPopup>:
    Button:
        on_release: root.on_ok_pressed()
";
        let f = extract(src, "/tmp/makera.kv");
        let r = f
            .references
            .iter()
            .find(|r| r.name == "on_ok_pressed")
            .expect("on_ok_pressed");
        assert_eq!(r.context, "OriginPopup");
    }

    #[test]
    fn property_expression_call_gets_enclosing_kv_rule_node() {
        let src = "\
<AngleSettings>:
    Label:
        text: root.get_setting('YAxisDistance')
    TextInput:
        text: root.get_setting('XAxisDistance')
        on_text: root.get_setting('Z')
";
        let f = extract(src, "/tmp/AngleSettings.kv");
        let refs: Vec<_> = f
            .references
            .iter()
            .filter(|r| r.name == "get_setting")
            .collect();
        assert_eq!(refs.len(), 3, "all three get_setting refs: {:?}", refs);
        // Every ref must be enclosed by some definition.
        for r in &refs {
            assert!(
                f.definitions
                    .iter()
                    .any(|d| r.site_byte >= d.start_byte && r.site_byte < d.end_byte),
                "get_setting at byte {} has no enclosing def: defs={:?}",
                r.site_byte,
                f.definitions
            );
        }
    }

    fn contexts(f: &FileFacts) -> Vec<(&str, &str)> {
        f.references
            .iter()
            .map(|r| (r.name.as_str(), r.context.as_str()))
            .collect()
    }

    #[test]
    fn a_selector_of_several_classes_after_another_rule() {
        let src = "\
<C>:
    Button:
        on_press: root.c()

<A, -B>:
    x: 1
<A,B>:
    Button:
        on_press: root.f()
<-D>:
    on_size: root.d()
<E, Dyn@Base+Mixin>:
    on_size: root.e()
";
        let f = extract(src, "/tmp/a.kv");
        assert_eq!(
            contexts(&f),
            vec![("c", "C"), ("f", "A,B"), ("d", "D"), ("e", "E,Dyn")]
        );
        let names: Vec<_> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "C.on_press:3",
                "A.on_press:9",
                "D.on_size:11",
                "E.on_size:13"
            ]
        );
        assert_eq!(f.classes.len(), 1);
        assert_eq!(f.classes[0].class_qn, "Dyn");
        assert_eq!(f.classes[0].base_types, vec!["Base", "Mixin"]);
    }

    #[test]
    fn imports_ids_and_bare_names() {
        let src = "\
#:import fmt util.helpers.make
#:import h util.helpers
<A>:
    MyList:
        id: lst
    Button:
        on_press: lst.refresh(); root.ids.lst.go()
        on_text: fmt(1); h.other(); open('x'); args[1].index(2)
<B>:
    on_x: lst.refresh()
";
        let f = extract(src, "/tmp/a.kv");
        assert_eq!(
            contexts(&f),
            vec![
                ("refresh", "MyList"),
                ("go", "MyList"),
                ("make", "import:util.helpers"),
                ("other", "import:util.helpers"),
                ("open", ""),
                ("index", "?"),
                // Another rule's id is not in scope.
                ("refresh", "Lst"),
            ]
        );
    }
}
