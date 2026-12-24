//! PowerShell plugin — callable extraction.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::collections::HashMap;
use std::path::Path;
use tree_sitter::{Node, Tree};

mod rewrite;
mod settle;

pub use settle::settle;

#[derive(Debug)]
pub struct PowerShellPlugin;

impl LanguagePlugin for PowerShellPlugin {
    fn id(&self) -> &'static str {
        "powershell"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".ps1", ".psm1", ".psd1"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &["pwsh", "powershell"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_powershell::LANGUAGE.into()
    }

    fn parse_source(&self, _path: &Path, source: &[u8]) -> Option<Vec<u8>> {
        rewrite::rewrite(source)
    }

    fn extract(
        &self,
        _ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "powershell");
        let mut w = PowerShellWalker {
            source,
            facts: &mut facts,
            scope: Vec::new(),
            bases: Vec::new(),
            assigned: Default::default(),
            functions: Vec::new(),
            variables: HashMap::new(),
            properties: HashMap::new(),
            receivers: Vec::new(),
            aliases: HashMap::new(),
        };
        w.collect_assignments(tree.root_node());
        w.walk(tree.root_node());
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("psd1"))
        {
            w.record_manifest_exports(tree.root_node());
            w.record_manifest_modules(tree.root_node());
        }
        w.type_receivers();
        w.read_aliases();
        facts
    }
}

struct PowerShellWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// The bases of each class of `scope`, as written.
    bases: Vec<Vec<String>>,
    /// Every value the file assigns each variable (lowercased, no `$`), as
    /// written: what `. $toolsPath\helpers.ps1` reads its directory from.
    assigned: super::include_path::Assigned,
    /// Start byte of each function and method around the node being read.
    functions: Vec<u32>,
    /// The type each variable is written to hold, by the function it is
    /// assigned in ([`SCRIPT`] outside any) and its name in lower case.
    /// `None` when that cannot be told, or two assignments disagree.
    variables: HashMap<(u32, String), Option<String>>,
    /// The type of each class property, by `class.property` in lower case.
    properties: HashMap<String, String>,
    /// Member calls whose receiver may have a written type.
    receivers: Vec<MemberCall>,
    /// `Set-Alias` names written at script level, in lower case.
    aliases: HashMap<String, Option<String>>,
}

struct MemberCall {
    /// The call's index in the references.
    index: usize,
    /// The function around it.
    scope: u32,
    /// The class around it, for `$this.Field`.
    class: String,
    /// The type written at the call itself (`[Foo]::M()`, `([Foo]$x).M()`).
    ty: Option<String>,
}

/// The scope of a variable assigned outside every function.
const SCRIPT: u32 = u32::MAX;

/// A variable's name as PowerShell compares it, and whether a scope prefix
/// makes it the script's (`$script:x`, `$global:x`).
fn variable_name(written: &str) -> (String, bool) {
    let n = written
        .trim_start_matches(['$', '@'])
        .trim_start_matches('{')
        .trim_end_matches('}')
        .to_ascii_lowercase();
    match n.split_once(':') {
        Some(("script" | "global", rest)) => (rest.to_string(), true),
        Some(("local" | "private" | "using", rest)) => (rest.to_string(), false),
        _ => (n, false),
    }
}

/// A function name without its scope: `function script:Get-X` defines
/// `Get-X`, which is how it is called.
fn unscoped(name: &str) -> &str {
    match name.split_once(':') {
        Some((scope, rest))
            if !rest.is_empty()
                && ["script", "global", "local", "private"]
                    .iter()
                    .any(|s| scope.eq_ignore_ascii_case(s)) =>
        {
            rest
        }
        _ => name,
    }
}

impl<'a> PowerShellWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }
    fn qn(&self, simple: &str) -> String {
        if self.scope.is_empty() {
            simple.to_string()
        } else {
            format!("{}.{simple}", self.scope.join("."))
        }
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "function_statement" => {
                self.record_function(node);
                self.functions.push(node.start_byte() as u32);
                self.walk_children(node);
                self.functions.pop();
                return;
            }
            "class_statement" => {
                let name = self
                    .child_kind(node, "simple_name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if !name.is_empty() {
                    // `class A : B, IFoo`: every later name is a base.
                    let mut c = node.walk();
                    let bases = node
                        .children(&mut c)
                        .take_while(|k| k.kind() != "{")
                        .filter(|k| k.kind() == "simple_name")
                        .skip(1)
                        .map(|k| self.text(k).to_string())
                        .collect();
                    self.bases.push(bases);
                    self.scope.push(name);
                    self.walk_children(node);
                    self.scope.pop();
                    self.bases.pop();
                } else {
                    self.walk_children(node);
                }
                return;
            }
            "class_method_definition" => {
                self.record_method(node);
                self.functions.push(node.start_byte() as u32);
                self.walk_children(node);
                self.functions.pop();
                return;
            }
            "command" => {
                self.record_command(node);
                self.walk_children(node);
                return;
            }
            "invokation_expression" => {
                self.record_invokation(node);
                self.walk_children(node);
                return;
            }
            // The command of a statement the grammar gave up on
            // (`Import-Module A, B`: an unquoted list).
            "command_name" if node.parent().is_some_and(|p| p.is_error()) => {
                self.record_broken_command(node);
            }
            "comment" => self.record_requires(node),
            "script_parameter" | "class_method_parameter" => {
                if let Some(v) = self.child_kind(node, "variable") {
                    let list = self.child_kind(node, "attribute_list").unwrap_or(node);
                    let ty = self.written_type(list);
                    self.hold(v, ty, true);
                }
            }
            "class_property_definition" => {
                if let (Some(v), Some(class)) =
                    (self.child_kind(node, "variable"), self.scope.last())
                    && let Some(ty) = self.written_type(node)
                {
                    let (name, _) = variable_name(self.text(v));
                    let key = format!("{}.{name}", class.to_ascii_lowercase());
                    self.properties.insert(key, ty);
                }
            }
            "assignment_expression" => self.record_assignment(node),
            "foreach_statement" => {
                if let Some(v) = self.child_kind(node, "variable") {
                    self.hold(v, None, false);
                }
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// The type literal among `node`'s children (or an attribute's), without
    /// its brackets; the last one, which is the one that converts.
    fn written_type(&self, node: Node) -> Option<String> {
        let mut c = node.walk();
        node.named_children(&mut c)
            .filter_map(|k| match k.kind() {
                "type_literal" => Some(k),
                "attribute" => self.child_kind(k, "type_literal"),
                _ => None,
            })
            .last()
            .map(|t| self.type_text(t))
    }

    fn type_text(&self, literal: Node) -> String {
        self.text(literal)
            .trim()
            .trim_start_matches('[')
            .strip_suffix(']')
            .unwrap_or_default()
            .trim()
            .to_string()
    }

    /// Record that `variable` is given a value of type `ty`. A type written
    /// on the variable (`declared`) converts every later value to it.
    fn hold(&mut self, variable: Node, ty: Option<String>, declared: bool) {
        let (name, script) = variable_name(self.text(variable));
        let scope = if script {
            SCRIPT
        } else {
            self.functions.last().copied().unwrap_or(SCRIPT)
        };
        let ty = ty.map(|t| if declared { format!("[{t}") } else { t });
        match self.variables.entry((scope, name)) {
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(ty);
            }
            std::collections::hash_map::Entry::Occupied(mut e) => {
                let kept = e.get().as_deref().is_some_and(|t| {
                    let is = t.trim_start_matches('[');
                    ty.as_deref().is_some_and(|n| {
                        n.trim_start_matches('[').eq_ignore_ascii_case(is)
                    }) || !declared && t.starts_with('[')
                });
                if !kept {
                    e.insert(None);
                }
            }
        }
    }

    fn record_assignment(&mut self, node: Node) {
        let Some(left) = self.child_kind(node, "left_assignment_expression") else {
            return;
        };
        let target = value_node(left);
        match target.kind() {
            "variable" => {
                let ty = node
                    .child_by_field_name("value")
                    .and_then(|v| self.value_type(v));
                self.hold(target, ty, false);
            }
            // `[Foo]$x = …`.
            "cast_expression" => {
                if let Some(v) = last_value(target).filter(|v| v.kind() == "variable") {
                    let ty = self.written_type(target);
                    self.hold(v, ty, true);
                }
            }
            // `$a, $b = …`.
            _ => {
                let mut stack = vec![target];
                while let Some(n) = stack.pop() {
                    match n.kind() {
                        "variable" => self.hold(n, None, false),
                        "array_literal_expression"
                        | "unary_expression"
                        | "expression_with_unary_operator"
                        | "cast_expression" => {
                            let mut c = n.walk();
                            stack.extend(n.named_children(&mut c));
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// The type an expression is seen to have: a construction
    /// (`[Foo]::new()`, `New-Object Foo`) or a conversion (`[Foo]$x`).
    fn value_type(&self, node: Node) -> Option<String> {
        let n = value_node(node);
        match n.kind() {
            "cast_expression" => self.written_type(n),
            "invokation_expression" => {
                let t = n.named_child(0).filter(|t| t.kind() == "type_literal")?;
                let m = self.child_kind(n, "member_name")?;
                self.text(m)
                    .trim()
                    .eq_ignore_ascii_case("new")
                    .then(|| self.type_text(t))
            }
            "command" => {
                let name = self.child_kind(n, "command_name")?;
                if !self.text(name).trim().eq_ignore_ascii_case("new-object") {
                    return None;
                }
                arguments(&self.text(n)[self.text(name).len()..])
                    .into_iter()
                    .find(|(p, _)| p.is_empty() || p == "typename")
                    .map(|(_, v)| unquoted(v).to_string())
            }
            _ => None,
        }
    }

    /// Hand each member call the type its receiver was written to hold, for
    /// [`settle`] to keep where a class of the tree has it: a `LocalType` of
    /// the call's own site.
    fn type_receivers(&mut self) {
        for call in std::mem::take(&mut self.receivers) {
            let (scope, class) = (call.scope, call.class);
            let r = &self.facts.references[call.index];
            let (ty, weak) = if call.ty.is_some() {
                (call.ty, false)
            } else if let Some(field) = r.receiver_hint.strip_prefix("this.") {
                let key = format!("{class}.{field}").to_ascii_lowercase();
                (self.properties.get(&key).cloned(), false)
            } else {
                let (name, script) = variable_name(&r.receiver_hint);
                let own = (!script)
                    .then(|| self.variables.get(&(scope, name.clone())))
                    .flatten();
                match own {
                    Some(t) => (t.clone(), false),
                    // The script's variable, or one a calling function set.
                    None => (
                        self.variables.get(&(SCRIPT, name)).cloned().flatten(),
                        scope != SCRIPT && !script,
                    ),
                }
            };
            if let Some(ty) = ty {
                self.facts.local_types.push(cgg_core::LocalType {
                    var_name: format!("{}.{}", r.receiver_hint, r.name),
                    type_name: ty.trim_start_matches('[').to_string(),
                    scope_byte: r.site_byte,
                    type_module: if weak { "script".into() } else { String::new() },
                });
            }
        }
    }

    /// `Set-Alias gf Get-Foo` / `New-Alias -Name gf -Value Get-Foo` at
    /// script level: the file's calls of `gf` are calls of `Get-Foo`.
    fn record_alias(&mut self, node: Node, rest: &str) {
        let (mut name, mut value) = (None, None);
        for (param, v) in arguments(rest) {
            match param.as_str() {
                "name" => name = Some(v),
                "value" => value = Some(v),
                "" if name.is_none() => name = Some(v),
                "" if value.is_none() => value = Some(v),
                _ => {}
            }
        }
        let (Some(name), Some(value)) = (name.map(unquoted), value.map(unquoted)) else {
            return;
        };
        if !is_command_word(name) || !is_command_word(value) {
            return;
        }
        let value = value.to_string();
        if self.functions.is_empty() {
            self.aliases
                .entry(name.to_ascii_lowercase())
                .and_modify(|v| {
                    if v.as_deref() != Some(value.as_str()) {
                        *v = None;
                    }
                })
                .or_insert_with(|| Some(value.clone()));
        }
        self.facts.references.push(RefRecord {
            name: value,
            receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            value_ref: true,
            ..Default::default()
        });
    }

    fn read_aliases(&mut self) {
        // A function comes after an alias of its name in lookup order, so
        // the alias is what a call reaches.
        if self.aliases.is_empty() {
            return;
        }
        for r in &mut self.facts.references {
            if r.receiver_hint.is_empty()
                && !r.dot_call
                && let Some(Some(target)) = self.aliases.get(&r.name.to_ascii_lowercase())
            {
                r.name = target.clone();
            }
        }
    }

    /// The text from the end of `name` to the end of its statement. Read
    /// from the source, since a list of bare names (`A, B`) is one the
    /// grammar gives up on.
    fn statement_rest(&self, name: Node) -> &'a str {
        let from = name.end_byte().min(self.source.len());
        let to = self.source.len().min(from + MAX_STATEMENT_BYTES);
        let rest = &self.source[from..to];
        let rest = match std::str::from_utf8(rest) {
            Ok(s) => s,
            Err(e) => std::str::from_utf8(&rest[..e.valid_up_to()]).unwrap_or(""),
        };
        &rest[..statement_len(rest)]
    }

    fn walk_children(&mut self, node: Node) {
        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                self.walk(c.node());
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    fn child_kind<'n>(&self, node: Node<'n>, kind: &str) -> Option<Node<'n>> {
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

    fn collect_assignments(&mut self, node: Node) {
        if node.kind() == "assignment_expression"
            && let Some(value) = node.child_by_field_name("value")
            && let Some(left) = node.named_child(0)
        {
            let left = self.text(left).trim();
            if let Some(name) = left.strip_prefix('$')
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | ':'))
            {
                let (name, value) =
                    (name.to_ascii_lowercase(), self.text(value).to_string());
                self.assigned.entry(name).or_default().push(value);
            }
        }
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            self.collect_assignments(k);
        }
    }

    /// The names and patterns a module manifest (`.psd1`) lists under
    /// `FunctionsToExport`, as [`PS_MANIFEST_EXPORT_KIND`] exports.
    fn record_manifest_exports(&mut self, node: Node) {
        if node.kind() == "hash_entry" {
            let is_functions = node.named_child(0).is_some_and(|k| {
                self.text(k)
                    .trim()
                    .eq_ignore_ascii_case("FunctionsToExport")
            });
            if is_functions && let Some(value) = node.named_child(1) {
                let mut names = Vec::new();
                self.string_literals(value, &mut names);
                self.facts.exports.extend(names.into_iter().map(|name| {
                    cgg_core::ExportRecord {
                        name,
                        kind: PS_MANIFEST_EXPORT_KIND.to_string(),
                        target: String::new(),
                    }
                }));
            }
            return;
        }
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            self.record_manifest_exports(k);
        }
    }

    fn string_literals(&self, node: Node, out: &mut Vec<String>) {
        if node.kind() == "string_literal" {
            let t = self.text(node).trim_matches(['\'', '"']).trim();
            if !t.is_empty() {
                out.push(t.to_string());
            }
            return;
        }
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            self.string_literals(k, out);
        }
    }

    /// The path a dot-source or `Import-Module` names, as an import.
    fn record_include(&mut self, node: Node, written: &str, literal_kind: &str) {
        let (kind, path) = super::include_path::powershell(written, &self.assigned)
            .map(|(k, p)| (k.unwrap_or(literal_kind), p))
            .unwrap_or_else(|| {
                let p = written.trim_matches(['"', '\'']).to_string();
                (literal_kind, p)
            });
        // Dot-sourced in a function, the file's definitions land in
        // that function's scope, not the script's.
        let scope = (literal_kind == "dot-source")
            .then(|| super::import_scope(node, &["function_statement"]))
            .flatten();
        self.facts.imports.push(ImportRecord {
            scope,
            kind: kind.into(),
            path,
            alias: String::new(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
        });
    }

    fn record_function(&mut self, node: Node) {
        let Some(name_node) = self.child_kind(node, "function_name") else {
            return;
        };
        let name = unscoped(self.text(name_node)).to_string();
        if name.is_empty() {
            return;
        }
        let qn = self.qn(&name);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: name,
            qualified_name: qn,
            variant: if self.scope.is_empty() {
                DefVariant::FreeFunction
            } else {
                DefVariant::InherentMethod
            },
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes: Vec::new(),
            ..Default::default()
        });
    }

    fn record_method(&mut self, node: Node) {
        // class_method_definition layout: [class_attribute ("static")?] [type_literal]? simple_name (...) { ... }
        // The method name is the FIRST simple_name child that isn't inside a type_literal.
        let mut name_node: Option<Node> = None;
        let mut is_static = false;
        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                let n = c.node();
                match n.kind() {
                    "class_attribute" => {
                        if self.text(n).contains("static") {
                            is_static = true;
                        }
                    }
                    "simple_name" if name_node.is_none() => {
                        name_node = Some(n);
                    }
                    _ => {}
                }
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
        let Some(name_node) = name_node else { return };
        let name = self.text(name_node).to_string();
        if name.is_empty() {
            return;
        }
        // Constructor: name equals enclosing class name.
        let is_ctor = self.scope.last().map(|s| s == &name).unwrap_or(false);
        let variant = if is_ctor {
            DefVariant::Constructor
        } else if is_static {
            DefVariant::StaticMethod
        } else {
            DefVariant::InherentMethod
        };
        let qn = self.qn(&name);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: name,
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes: Vec::new(),
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    fn record_command(&mut self, node: Node) {
        // `command_name` may sit directly under `command` or one level down inside
        // `command_name_expr` (dot-source form: `. .\path.ps1`).
        // Dot-sourcing: `. .\file.ps1`, `. "$PSScriptRoot\x.ps1"`,
        // `. (Join-Path $dir 'x.ps1')`. A script block (`. { … }`) or a
        // command (`. choco pack`) names no file.
        let dot = self
            .child_kind(node, "command_invokation_operator")
            .is_some_and(|op| self.text(op).trim() == ".");
        if dot && let Some(target) = node.child_by_field_name("command_name") {
            let written = self.text(target).trim().to_string();
            let file = written
                .trim_end_matches(['"', '\'', ')', ' '])
                .to_ascii_lowercase();
            if file.ends_with(".ps1") || file.ends_with(".psm1") {
                self.record_include(node, &written, "dot-source");
                return;
            }
        }
        let name_node = self.child_kind(node, "command_name").or_else(|| {
            let wrap = self.child_kind(node, "command_name_expr")?;
            // `& 'Get-X'`: a command named by a constant string.
            self.child_kind(wrap, "command_name").or_else(|| {
                self.child_kind(wrap, "string_literal")
                    .filter(|s| is_command_word(unquoted(self.text(*s))))
            })
        });
        let Some(name_node) = name_node else { return };
        let name = unscoped(unquoted(self.text(name_node).trim())).to_string();
        if name.is_empty() {
            return;
        }

        // `using namespace|module|assembly X` is parsed as a command whose name is "using".
        if name.eq_ignore_ascii_case("using") {
            self.record_using(node);
            return;
        }
        if is_import_command(&name) {
            self.record_import(node, name_node);
            return;
        }
        if name.eq_ignore_ascii_case("set-alias")
            || name.eq_ignore_ascii_case("new-alias")
        {
            self.record_alias(node, self.statement_rest(name_node));
        }
        // `Export-ModuleMember -Function A, B-*`: a module exports only
        // the functions named (patterns allowed). Recorded as
        // `ps-export` names; an empty name marks the command itself
        // (with no `-Function`, no function is exported).
        if name.eq_ignore_ascii_case("export-modulemember") {
            self.record_exports(name_node);
        }
        if dot && !name.contains(' ') && name.contains(['\\', '/']) {
            self.record_include(node, &name, "dot-source");
            return;
        }

        self.facts.references.push(RefRecord {
            name,
            receiver_hint: String::new(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            ..Default::default()
        });
    }

    fn record_using(&mut self, node: Node) {
        // `using <namespace|module|assembly> <target>` — flat command_elements.
        let Some(elements) = self.child_kind(node, "command_elements") else {
            return;
        };
        let mut kind: Option<String> = None;
        let mut target: Option<String> = None;
        let mut c = elements.walk();
        if c.goto_first_child() {
            loop {
                let n = c.node();
                if n.kind() == "generic_token" {
                    let text = self.text(n).trim().to_string();
                    if kind.is_none() {
                        kind = Some(text);
                    } else if target.is_none() {
                        target = Some(text);
                    }
                }
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
        if let (Some(kind), Some(target)) = (kind, target) {
            self.facts.imports.push(ImportRecord {
                scope: None,
                kind: format!("using-{}", kind.to_ascii_lowercase()),
                path: target,
                alias: String::new(),
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
            });
        }
    }

    /// Every module an `Import-Module` names: `X`, `'X'`, `A, B`,
    /// `@('A', 'B')`, positional or after `-Name`.
    fn record_import(&mut self, node: Node, name: Node) {
        let rest = self.statement_rest(name);
        for (param, written) in arguments(rest) {
            if !matches!(param.as_str(), "" | "name" | "fullyqualifiedname") {
                continue;
            }
            for w in list_items(written) {
                // `-Name (Join-Path -Path $p -ChildPath 'DscResource.Common')`
                // names its module only inside the computed path: take the
                // `-ChildPath` literal. Every dsccommunity resource imports
                // its helpers this way. The module's name stays an import of
                // its own beside the place it is at: framework detection
                // reads it.
                let module = child_path(w).or_else(|| module_name(w));
                if let Some(path) = module {
                    self.push_module(node, path);
                }
                let place = super::include_path::powershell(w, &self.assigned)
                    .is_some_and(|(k, _)| k.is_some());
                if place {
                    self.record_include(node, w, "import-module");
                }
            }
        }
    }

    fn push_module(&mut self, node: Node, path: String) {
        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: "import-module".into(),
            path,
            alias: String::new(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
        });
    }

    /// `#Requires -Modules A, @{ ModuleName = 'B'; … }`: PowerShell imports
    /// each before it runs the script.
    fn record_requires(&mut self, node: Node) {
        let text = self.text(node);
        let Some(rest) = text
            .get(..9)
            .filter(|h| h.eq_ignore_ascii_case("#requires"))
            .map(|_| &text[9..])
        else {
            return;
        };
        let names: Vec<String> = arguments(rest)
            .into_iter()
            .filter(|(p, _)| p == "modules" || p == "module")
            .flat_map(|(_, v)| list_items(v))
            .filter_map(module_name)
            .collect();
        for n in names {
            self.push_module(node, n);
        }
    }

    fn record_exports(&mut self, name: Node) {
        let rest = self.statement_rest(name);
        for n in std::iter::once(String::new()).chain(ps_exported_functions(rest)) {
            self.facts.exports.push(cgg_core::ExportRecord {
                name: n,
                kind: PS_EXPORT_KIND.to_string(),
                target: String::new(),
            });
        }
    }

    /// A command whose arguments the grammar could not read: its name is
    /// still the one called.
    fn record_broken_command(&mut self, name: Node) {
        let text = unscoped(self.text(name).trim()).to_string();
        if is_import_command(&text) {
            self.record_import(name, name);
        } else if is_command_word(&text) {
            if text.eq_ignore_ascii_case("export-modulemember") {
                self.record_exports(name);
            }
            self.facts.references.push(RefRecord {
                name: text,
                site_line: (name.start_position().row as u32) + 1,
                site_byte: name.start_byte() as u32,
                ..Default::default()
            });
        }
    }

    /// The module files a manifest loads (`RootModule`, `NestedModules`),
    /// as includes beside it.
    fn record_manifest_modules(&mut self, node: Node) {
        if node.kind() == "hash_entry" {
            let key = node.named_child(0).map(|k| self.text(k).trim());
            let loads = key.is_some_and(|k| {
                ["RootModule", "ModuleToProcess", "NestedModules"]
                    .iter()
                    .any(|n| k.eq_ignore_ascii_case(n))
            });
            if loads && let Some(value) = node.named_child(1) {
                let mut names = Vec::new();
                self.string_literals(value, &mut names);
                for n in names {
                    let n = n.replace('\\', "/");
                    let lower = n.to_ascii_lowercase();
                    if lower.ends_with(".psm1") || lower.ends_with(".ps1") {
                        self.facts.imports.push(ImportRecord {
                            scope: None,
                            kind: super::include_path::OWN_DIR_KIND.into(),
                            path: format!("./{}", n.trim_start_matches("./")),
                            alias: String::new(),
                            site_line: (node.start_position().row as u32) + 1,
                            site_byte: node.start_byte() as u32,
                        });
                    }
                }
            }
            return;
        }
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            self.record_manifest_modules(k);
        }
    }

    fn record_invokation(&mut self, node: Node) {
        // invokation_expression: receiver (variable|type_literal) [.|::] member_name argument_list
        let member = self
            .child_kind(node, "member_name")
            .and_then(|m| self.child_kind(m, "simple_name").or(Some(m)))
            // `GetValue[string]`: a generic method's type arguments.
            .map(|n| self.text(n).split('[').next().unwrap_or("").to_string())
            .unwrap_or_default();
        if member.is_empty() {
            return;
        }

        let mut receiver = String::new();
        let mut type_receiver = false;
        let mut ty = None;
        let value = node.named_child(0).map(value_node);
        match value.map(|v| (v.kind(), v)) {
            Some(("variable", v)) => {
                receiver = self.text(v).trim_start_matches('$').to_string();
            }
            Some(("type_literal", v)) => {
                type_receiver = true;
                // e.g. [Service] — capture the inner type name
                receiver = self.type_text(v);
                ty = Some(receiver.clone());
            }
            Some(("cast_expression" | "invokation_expression", v)) => {
                ty = self.value_type(v);
            }
            // `$this.Field.M()`.
            Some(("member_access", v)) => {
                if let (Some(of), Some(field)) = (
                    self.child_kind(v, "variable"),
                    self.child_kind(v, "member_name"),
                ) && self.text(of).eq_ignore_ascii_case("$this")
                {
                    receiver = format!("this.{}", self.text(field).trim());
                }
            }
            _ => {}
        }
        let arity = self.argument_count(node);
        // A method is never a command: with a receiver that cannot be read
        // the call is still no call of a function.
        let dot_call = receiver.is_empty() || receiver.starts_with("this.");
        // `[Box]::new(…)` constructs a `Box`: its constructor is named
        // after the class, and looked up on it. A PowerShell class has no
        // namespace, so a dotted type (`[System.Text.StringBuilder]`) is
        // a .NET one, never a class of the tree.
        if type_receiver && member.eq_ignore_ascii_case("new") && !receiver.contains('.')
        {
            let ctor = crate::receiver::type_simple_name(&receiver).to_string();
            if !ctor.is_empty() {
                self.facts.references.push(RefRecord {
                    name: ctor,
                    receiver_hint: receiver,
                    site_line: (node.start_position().row as u32) + 1,
                    site_byte: node.start_byte() as u32,
                    typed_receiver: true,
                    arity,
                    ..Default::default()
                });
                return;
            }
        }
        if ty.is_some() || !receiver.is_empty() {
            self.receivers.push(MemberCall {
                index: self.facts.references.len(),
                scope: self.functions.last().copied().unwrap_or(SCRIPT),
                class: self.scope.last().cloned().unwrap_or_default(),
                ty,
            });
        }
        self.facts.references.push(RefRecord {
            name: member,
            receiver_hint: receiver,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            dot_call,
            arity,
            ..Default::default()
        });
    }

    /// How many arguments a member call passes, which picks among a class's
    /// overloads.
    fn argument_count(&self, node: Node) -> Option<u32> {
        let list = self.child_kind(node, "argument_list")?;
        if list.has_error() {
            return None;
        }
        let Some(args) = self.child_kind(list, "argument_expression_list") else {
            return Some(0);
        };
        let mut c = args.walk();
        Some(
            args.named_children(&mut c)
                .filter(|a| a.kind() == "argument_expression")
                .count() as u32,
        )
    }
}

/// The value `node` stands for, below the levels the grammar wraps each
/// expression in and the parentheses around it.
fn value_node(node: Node) -> Node {
    let mut n = node;
    loop {
        let wraps = match n.kind() {
            "parenthesized_expression" => n.named_child_count() == 1,
            "variable" | "command" | "string_literal" => false,
            k => n.child_count() == 1 && (k.starts_with("pipeline") || is_level(k)),
        };
        match n.named_child(0).filter(|_| wraps) {
            Some(c) => n = c,
            None => return n,
        }
    }
}

/// The operand of a cast.
fn last_value(node: Node) -> Option<Node> {
    let n = u32::try_from(node.named_child_count()).ok()?;
    node.named_child(n.checked_sub(1)?).map(value_node)
}

/// Whether `kind` is a precedence level of the grammar's expressions, which
/// wraps the next one when its operator is not written.
fn is_level(kind: &str) -> bool {
    matches!(
        kind,
        "left_assignment_expression"
            | "logical_expression"
            | "bitwise_expression"
            | "comparison_expression"
            | "additive_expression"
            | "multiplicative_expression"
            | "format_expression"
            | "range_expression"
            | "array_literal_expression"
            | "unary_expression"
            | "expression_with_unary_operator"
    )
}

/// How much of the source one statement's arguments are read from.
const MAX_STATEMENT_BYTES: usize = 8 * 1024;

fn is_import_command(name: &str) -> bool {
    name.eq_ignore_ascii_case("import-module") || name.eq_ignore_ascii_case("ipmo")
}

/// `s` without the quotes around it.
fn unquoted(s: &str) -> &str {
    let s = s.trim();
    ['"', '\'']
        .iter()
        .find_map(|q| s.strip_prefix(*q)?.strip_suffix(*q))
        .unwrap_or(s)
}

/// Whether `s` is a plain command or type name: no path, variable or
/// expression.
fn is_command_word(s: &str) -> bool {
    s.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
}

/// Where each top-level character of `s` is: calls `f` with every one
/// outside quotes, comments' and brackets' insides, until it says stop.
fn top_level(s: &str, mut f: impl FnMut(usize, char) -> bool) {
    let (mut depth, mut quote, mut skip) = (0usize, None::<char>, false);
    for (i, c) in s.char_indices() {
        if skip {
            skip = false;
            continue;
        }
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else if c == '`' && q == '"' {
                    skip = true;
                }
                continue;
            }
            None => match c {
                '"' | '\'' => quote = Some(c),
                '(' | '{' | '[' => depth += 1,
                ')' | '}' | ']' if depth > 0 => {
                    depth -= 1;
                    continue;
                }
                _ => {}
            },
        }
        if depth == 0 && quote.is_none() && !f(i, c) {
            return;
        }
    }
}

/// How long the statement `s` starts with is: up to a line end no backtick
/// or comma continues, or what else ends a command.
fn statement_len(s: &str) -> usize {
    let mut end = s.len();
    let mut last = ' ';
    top_level(s, |i, c| {
        let ends = match c {
            '\n' => !matches!(last, '`' | ','),
            ';' | '|' | ')' | '}' | '&' => true,
            '#' => s[..i].ends_with(char::is_whitespace),
            _ => false,
        };
        if ends {
            end = i;
        } else if !matches!(c, ' ' | '\t' | '\r') {
            last = c;
        }
        !ends
    });
    end
}

/// The arguments of a command: each value with the parameter it follows, in
/// lower case (empty for a positional one). A list (`A, B`) is one value. A
/// switch takes no value.
fn arguments(s: &str) -> Vec<(String, &str)> {
    const SWITCHES: &[&str] = &[
        "force",
        "global",
        "passthru",
        "verbose",
        "debug",
        "noclobber",
        "disablenamechecking",
        "ascustomobject",
        "skipeditioncheck",
        "usewindowspowershell",
        "whatif",
        "confirm",
    ];
    // Cut at blanks, but not at one beside a comma.
    let mut words: Vec<(usize, usize)> = Vec::new();
    let mut from = 0;
    let mut word = |from: usize, to: usize| {
        if from == to {
            return;
        }
        match words.last_mut() {
            Some(w) if s[..w.1].ends_with(',') || s[from..].starts_with(',') => w.1 = to,
            _ => words.push((from, to)),
        }
    };
    top_level(s, |i, c| {
        if c.is_whitespace() || c == '`' {
            word(from, i);
            from = i + c.len_utf8();
        }
        true
    });
    word(from, s.len());
    let mut out = Vec::new();
    let mut param = String::new();
    for (a, b) in words {
        let w = s[a..b].trim();
        if let Some(p) = w
            .strip_prefix('-')
            .filter(|p| p.starts_with(|c: char| c.is_ascii_alphabetic()))
        {
            let (name, value) = p.split_once(':').unwrap_or((p, ""));
            let name = name.to_ascii_lowercase();
            if SWITCHES.contains(&name.as_str()) {
                param.clear();
            } else if value.is_empty() {
                param = name;
            } else {
                out.push((name, value));
                param.clear();
            }
        } else if !w.is_empty() {
            out.push((std::mem::take(&mut param), w));
        }
    }
    out
}

/// The members of a list written `A, 'B'` or `@('A', 'B')`.
fn list_items(s: &str) -> Vec<&str> {
    let s = s.trim();
    let s = s
        .strip_prefix("@(")
        .and_then(|i| i.strip_suffix(')'))
        .unwrap_or(s);
    let mut out = Vec::new();
    let mut from = 0;
    top_level(s, |i, c| {
        if c == ',' || c == '\n' {
            out.push(s[from..i].trim());
            from = i + 1;
        }
        true
    });
    out.push(s[from..].trim());
    out.retain(|i| !i.is_empty() && *i != "`");
    out
}

/// The literal after `-ChildPath` in a computed module path.
fn child_path(w: &str) -> Option<String> {
    const FLAG: &str = "-childpath";
    let i = w.to_ascii_lowercase().find(FLAG)?;
    let rest = w[i + FLAG.len()..].trim_start();
    let q = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let lit = rest[1..].split(q).next()?.trim();
    (!lit.is_empty()).then(|| lit.to_string())
}

/// The module `w` names: a literal name or path, or a module specification's
/// `ModuleName`.
fn module_name(w: &str) -> Option<String> {
    if let Some(spec) = w.strip_prefix("@{") {
        const KEY: &str = "modulename";
        let i = spec.to_ascii_lowercase().find(KEY)?;
        let rest = spec[i + KEY.len()..]
            .trim_start_matches(['"', '\''])
            .trim_start()
            .strip_prefix('=')?
            .trim_start();
        let end = rest.find([';', '}', '\n']).unwrap_or(rest.len());
        return module_name(rest[..end].trim());
    }
    let n = unquoted(w);
    (!n.is_empty() && !n.contains(['$', '@', '(', '{', '"', '\''])).then(|| n.to_string())
}

/// A function name (or wildcard pattern) `Export-ModuleMember` exports;
/// an empty name marks a module that calls it.
pub const PS_EXPORT_KIND: &str = "ps-export";

/// A function name or pattern a module manifest's `FunctionsToExport`
/// lists.
pub const PS_MANIFEST_EXPORT_KIND: &str = "ps-manifest-export";

/// Whether `name` matches a PowerShell wildcard pattern (`Get-*`, `?`),
/// ignoring case as PowerShell does.
pub fn wildcard_matches(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let n: Vec<char> = name.to_ascii_lowercase().chars().collect();
    let (mut pi, mut ni) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ni));
            pi += 1;
        } else if let Some((sp, sn)) = star {
            pi = sp + 1;
            ni = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// The `-Function` values of an `Export-ModuleMember` (the first
/// positional argument is `-Function`): names and patterns as written; a
/// variable or expression, whose names cannot be read, is `*`.
fn ps_exported_functions(args: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut taking = true;
    for tok in args.split(|c: char| c.is_whitespace() || c == ',') {
        let tok = tok.trim();
        if tok.is_empty() || tok == "`" {
            continue;
        }
        if let Some(param) = tok.strip_prefix('-')
            && param.chars().next().is_some_and(char::is_alphabetic)
        {
            taking =
                "function".starts_with(&param.to_ascii_lowercase()) && param.len() >= 2;
            continue;
        }
        if !taking {
            continue;
        }
        let t = tok
            .trim_start_matches("@(")
            .trim_end_matches(')')
            .trim_matches(|c| c == '\'' || c == '"');
        if t.is_empty() {
            continue;
        }
        if t.starts_with('$') || t.contains('(') {
            out.push("*".to_string());
        } else {
            out.push(t.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_powershell::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        PowerShellPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.ps1"),
            &tree,
            src.as_bytes(),
        )
    }

    /// `Export-ModuleMember` names the functions a module exports.
    #[test]
    fn export_module_member_records_the_exported_functions() {
        let f = extract(
            "function Get-A { 1 }\nExport-ModuleMember -Function Get-A, 'Set-*' -Alias x\nExport-ModuleMember Get-B\nExport-ModuleMember -Variable v\n",
        );
        let got: Vec<&str> = f
            .exports
            .iter()
            .filter(|e| e.kind == PS_EXPORT_KIND)
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(got, vec!["", "Get-A", "Set-*", "", "Get-B", ""]);
        // A list of bare names, one to a line, with a comment after it.
        let f = extract(
            "Export-ModuleMember -Function Get-A, Get-B\nExport-ModuleMember -Function `\n  Get-C, `\n  Get-D # Get-E\nGet-F\n",
        );
        let got: Vec<&str> = f.exports.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(got, vec!["", "Get-A", "Get-B", "", "Get-C", "Get-D"]);
    }

    #[test]
    fn a_scope_prefix_is_no_part_of_a_function_name() {
        let f = extract(
            "function script:Get-A { }\nfunction global:Get-B { Script:Get-A }\nfunction my:Get-C { }\n",
        );
        let defs: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(defs, vec!["Get-A", "Get-B", "my:Get-C"]);
        assert!(f.references.iter().any(|r| r.name == "Get-A"));
    }

    #[test]
    fn dot_sources_and_module_paths_are_read() {
        let f = extract(
            "$tools = Split-Path -parent $MyInvocation.MyCommand.Definition\n\
             . $tools\\a.ps1\n. \"$PSScriptRoot\\..\\b.ps1\" -X\n\
             . (Join-Path $repo 'c.ps1') @args\n. .\\d.ps1\n. choco pack\n\
             . $config\n. { 1 }\nImport-Module \"$PSScriptRoot\\M.psm1\" -Force\n\
             Import-Module -Name Pester\n",
        );
        let got: Vec<(&str, &str)> = f
            .imports
            .iter()
            .map(|i| (i.kind.as_str(), i.path.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("source-own-dir", "./a.ps1"),
                ("source-own-dir", "../b.ps1"),
                ("source-dynamic-dir", "c.ps1"),
                ("dot-source", "d.ps1"),
                ("source-own-dir", "./M.psm1"),
                ("import-module", "Pester"),
            ]
        );
    }

    #[test]
    fn free_function() {
        let src =
            "function Get-Greeting { param([string]$Name) Write-Host \"hi $Name\" }\n";
        let f = extract(src);
        assert!(
            f.definitions.iter().any(|d| d.simple_name == "Get-Greeting"
                && d.variant == DefVariant::FreeFunction),
            "defs: {:?}",
            f.definitions
        );
    }

    #[test]
    fn filter_is_callable() {
        let src = "filter Double { $_ * 2 }\n";
        let f = extract(src);
        assert!(f.definitions.iter().any(|d| d.simple_name == "Double"));
    }

    #[test]
    fn class_methods() {
        let src = "\
class Service {
    [string]$Name
    Service([string]$n) { $this.Name = $n }
    [void] Run() { Write-Host \"x\" }
    static [Service] Create() { return [Service]::new(\"x\") }
}
";
        let f = extract(src);
        let by: std::collections::HashMap<_, _> = f
            .definitions
            .iter()
            .map(|d| (d.qualified_name.clone(), d.variant))
            .collect();
        assert_eq!(
            by.get("Service.Service"),
            Some(&DefVariant::Constructor),
            "by: {by:?}"
        );
        assert_eq!(by.get("Service.Run"), Some(&DefVariant::InherentMethod));
        assert_eq!(by.get("Service.Create"), Some(&DefVariant::StaticMethod));
    }

    #[test]
    fn cmdlet_call_captured() {
        let src = "Get-Greeting -Name \"world\"\n";
        let f = extract(src);
        assert!(
            f.references.iter().any(|r| r.name == "Get-Greeting"),
            "refs: {:?}",
            f.references
        );
    }

    #[test]
    fn method_invokation_captured() {
        let src = "$svc.Run()\n[Service]::Create()\n";
        let f = extract(src);
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "Run" && r.receiver_hint == "svc"),
            "refs: {:?}",
            f.references
        );
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "Create" && r.receiver_hint == "Service"),
            "refs: {:?}",
            f.references
        );
    }

    #[test]
    fn import_module_captured() {
        let src = "Import-Module Foo\n";
        let f = extract(src);
        assert!(
            f.imports
                .iter()
                .any(|i| i.path == "Foo" && i.kind == "import-module"),
            "imports: {:?}",
            f.imports
        );
    }

    #[test]
    fn using_namespace_captured() {
        let src = "using namespace System.IO\n";
        let f = extract(src);
        assert!(
            f.imports
                .iter()
                .any(|i| i.path == "System.IO" && i.kind == "using-namespace"),
            "imports: {:?}",
            f.imports
        );
    }

    #[test]
    fn dot_source_captured() {
        let src = ". .\\helper.ps1\n";
        let f = extract(src);
        assert!(
            f.imports.iter().any(|i| i.kind == "dot-source"),
            "imports: {:?}",
            f.imports
        );
    }

    #[test]
    fn computed_import_module_path_records_the_child_path() {
        let f = extract(
            "$modulePath = Split-Path -Path $PSScriptRoot -Parent\nImport-Module -Name (Join-Path -Path $modulePath -ChildPath 'DscResource.Common')\n",
        );
        assert!(
            f.imports
                .iter()
                .any(|i| i.kind == "import-module" && i.path == "DscResource.Common"),
            "{:?}",
            f.imports
        );
    }

    #[test]
    fn type_new_calls_the_class_constructor() {
        let f = extract(
            "function M { $a = [Box]::new(1); $b = [System.Text.StringBuilder]::new() }",
        );
        let refs: Vec<(&str, &str, bool)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str(), r.typed_receiver))
            .collect();
        assert!(refs.contains(&("Box", "Box", true)), "{refs:?}");
        // Near miss: a .NET type keeps the reading it had.
        assert!(
            refs.contains(&("new", "System.Text.StringBuilder", false)),
            "{refs:?}"
        );
    }

    fn modules(src: &str) -> Vec<String> {
        extract(src)
            .imports
            .into_iter()
            .filter(|i| i.kind == "import-module")
            .map(|i| i.path)
            .collect()
    }

    #[test]
    fn every_module_of_an_import_is_recorded() {
        for (src, want) in [
            ("Import-Module 'Pester'", vec!["Pester"]),
            ("Import-Module \"ImportExcel\" -Force", vec!["ImportExcel"]),
            ("Import-Module A, 'B', C", vec!["A", "B", "C"]),
            ("Import-Module A,B", vec!["A", "B"]),
            ("Import-Module -Name D, E -Force", vec!["D", "E"]),
            ("Import-Module -Name:D", vec!["D"]),
            ("Import-Module @('F','G')", vec!["F", "G"]),
            ("ipmo H; Get-X I", vec!["H"]),
            ("import-module J | Out-Null", vec!["J"]),
            (
                "Import-Module -Force -Name 'K' -MinimumVersion 5.0",
                vec!["K"],
            ),
            ("Import-Module A, `\n  B\nGet-X C", vec!["A", "B"]),
            ("Import-Module L # and, M", vec!["L"]),
            // Named by a variable, or by nothing the source spells.
            ("Import-Module $x -Prefix P", vec![]),
            ("Import-Module @splat", vec![]),
            ("Import-Module \"$dir/M.psm1\"", vec![]),
        ] {
            assert_eq!(modules(src), want, "{src}");
        }
    }

    #[test]
    fn required_modules_are_imports() {
        for (src, want) in [
            ("#Requires -Modules P, 'Q'\n", vec!["P", "Q"]),
            (
                "#requires -Module @{ ModuleName='R'; ModuleVersion='1.0' }, S\n",
                vec!["R", "S"],
            ),
            ("#Requires -Version 5.1 -Modules T\n", vec!["T"]),
            ("#Requires -Version 5.1\n", vec![]),
            ("# Requires -Modules U\n", vec![]),
        ] {
            assert_eq!(modules(src), want, "{src}");
        }
    }
}
