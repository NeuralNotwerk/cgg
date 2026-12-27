//! HCL plugin: the dependency graph of Terraform and OpenTofu modules, and
//! of the other tools configured in HCL (Packer, Terragrunt, Docker Bake,
//! Nomad, Atlas).
//!
//! Labelled blocks and `locals` entries are the definitions. What their
//! expressions read (`var.x`, `aws_vpc.main.id`, `module.vpc.id`) goes to
//! [`HclFacts`], which `cgg_resolve::hcl_refs` binds: a name belongs to the
//! module it is written in, which is a directory. Function calls are
//! ordinary references.

use crate::LanguagePlugin;
use cgg_core::{
    DefRecord, DefVariant, FileFacts, HclFacts, HclRef, RefRecord, ids::FileId,
};
use std::path::Path;
use tree_sitter::{Node, Tree};

/// Which files share one set of names with an HCL file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HclKind {
    /// Terraform and OpenTofu: every file of the directory.
    Module,
    /// A `terraform test` file: its own `run` blocks, and the names of the
    /// module it tests.
    Test,
    /// Packer: every `.pkr.hcl` file of the directory.
    Packer,
    /// Any other tool: the file alone.
    File,
}

/// The kind of an HCL file, by its name.
pub fn hcl_kind(path: &Path) -> HclKind {
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().to_lowercase());
    let ends = |all: &[&str]| all.iter().any(|e| name.ends_with(e));
    if ends(&[".tf", ".tofu", ".tfvars", ".tfquery.hcl"]) {
        HclKind::Module
    } else if ends(&[".tftest.hcl", ".tofutest.hcl"]) {
        HclKind::Test
    } else if ends(&[".pkr.hcl"]) {
        HclKind::Packer
    } else {
        HclKind::File
    }
}

/// Arguments of a `module` block that Terraform reads itself; every other
/// one sets a variable of the module.
const MODULE_META: &[&str] = &[
    "source",
    "version",
    "count",
    "for_each",
    "providers",
    "depends_on",
];

#[derive(Debug)]
pub struct HclPlugin;

impl LanguagePlugin for HclPlugin {
    fn id(&self) -> &'static str {
        "hcl"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".tf", ".tofu", ".hcl", ".tfvars"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &[]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_hcl::LANGUAGE.into()
    }

    fn extract(
        &self,
        _ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "hcl");
        let mut w = HclWalker {
            source,
            facts: &mut facts,
            kind: hcl_kind(path),
            hcl: HclFacts::default(),
            blocks: Vec::new(),
            bound: Vec::new(),
        };
        w.walk(tree.root_node());
        let mut hcl = w.hcl;
        // A variable written alone (`TAG`, Docker Bake) is one only when
        // the file declares it.
        hcl.refs.retain(|r| {
            r.targets.first().is_none_or(|t| {
                !t.starts_with(BARE)
                    || facts
                        .definitions
                        .iter()
                        .any(|d| d.qualified_name == t[BARE.len()..])
            })
        });
        for r in &mut hcl.refs {
            for t in &mut r.targets {
                if let Some(rest) = t.strip_prefix(BARE) {
                    *t = rest.to_string();
                }
            }
        }
        if hcl != HclFacts::default() {
            facts.hcl = Some(Box::new(hcl));
        }
        facts
    }
}

/// Marks a target read from a name with no `var.` before it, until the
/// file's declarations are known.
const BARE: &str = "\u{1}";

struct HclWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    kind: HclKind,
    hcl: HclFacts,
    /// The labels, type first, of the blocks around the node, outermost
    /// first.
    blocks: Vec<Vec<String>>,
    /// Names bound by the `for` expressions, `dynamic` blocks and
    /// `function` parameters around the node.
    bound: Vec<String>,
}

impl<'a> HclWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "block" => self.block(node),
            "attribute" => self.attribute(node),
            "function_call" => {
                self.record_call(node);
                self.walk_children(node);
            }
            "for_tuple_expr" | "for_object_expr" | "template_for" => self.for_expr(node),
            "object_elem" => {
                // `{ name = value }`: a bare key is a string.
                let mut c = node.walk();
                for (i, part) in node.named_children(&mut c).enumerate() {
                    if i > 0 || !self.is_plain_key(part) {
                        self.walk(part);
                    }
                }
            }
            "variable_expr" => self.traversal(node),
            _ => self.walk_children(node),
        }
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

    /// `name` or `aws.west` before the `=` of an object element, which is
    /// no expression unless it is in parentheses.
    fn is_plain_key(&self, key: Node) -> bool {
        key.named_child(0)
            .is_some_and(|c| c.kind() == "variable_expr")
    }

    /// `for k, v in xs : …` binds `k` and `v` in all but `xs`.
    fn for_expr(&mut self, node: Node) {
        let depth = self.bound.len();
        let mut names = Vec::new();
        let mut c = node.walk();
        for part in node.children(&mut c) {
            if matches!(part.kind(), "for_intro" | "template_for_start") {
                let mut p = part.walk();
                for x in part.named_children(&mut p) {
                    if x.kind() == "identifier" {
                        names.push(self.text(x).to_string());
                    } else {
                        self.walk(x);
                    }
                }
                self.bound.append(&mut names);
            } else {
                self.walk(part);
            }
        }
        self.bound.truncate(depth);
    }

    /// The type and labels of a block.
    fn labels(&self, node: Node) -> Vec<String> {
        let mut c = node.walk();
        node.children(&mut c)
            .take_while(|c| c.kind() != "block_start")
            .filter(|c| matches!(c.kind(), "identifier" | "string_lit"))
            .map(|c| self.text(c).trim_matches('"').to_string())
            .filter(|t| !t.is_empty())
            .collect()
    }

    fn block(&mut self, node: Node) {
        let labels = self.labels(node);
        // Nothing names a block nested in a Terraform one (`dynamic
        // "ingress"`, `provisioner "local-exec"`): it is part of it.
        let nested = !self.blocks.is_empty();
        if labels.len() >= 2
            && !(nested && matches!(self.kind, HclKind::Module | HclKind::Test))
            && !(nested && labels[0] == "dynamic")
        {
            // A block is named by its whole label path: its last label is
            // no function name, so `upper("a")` never reaches `resource "x"
            // "upper"`. A `function "f"` block (Docker Bake, Packer) is the
            // one block a call names.
            let simple =
                (labels.len() == 2 && labels[0] == "function").then(|| labels[1].clone());
            self.define(node, simple, labels.join("::"));
        }
        // `build { source "source.amazon-ebs.x" { … } }`.
        if self.kind == HclKind::Packer
            && nested
            && labels.len() == 2
            && labels[0] == "source"
        {
            self.quoted(node, &labels[1]);
        }
        let depth = self.bound.len();
        if labels.first().is_some_and(|t| t == "function") {
            let params = self.value_of(node, "params");
            self.bind_names(params);
        }
        if nested && labels.len() == 2 && labels[0] == "dynamic" {
            self.dynamic(node, labels);
        } else {
            self.blocks.push(labels);
            self.walk_children(node);
            self.blocks.pop();
        }
        self.bound.truncate(depth);
    }

    /// `dynamic "ingress" { for_each = xs  content { … ingress.value … } }`:
    /// the label, or the `iterator`, is a name inside `content` only.
    fn dynamic(&mut self, node: Node, labels: Vec<String>) {
        let iterator = self
            .value_of(node, "iterator")
            .map_or_else(|| labels[1].clone(), |v| self.text(v).to_string());
        self.blocks.push(labels);
        for part in body_items(node) {
            if part.kind() == "block" || self.attribute_name(part) == "labels" {
                self.bound.push(iterator.clone());
                self.walk(part);
                self.bound.pop();
            } else if self.attribute_name(part) != "iterator" {
                self.walk(part);
            }
        }
        self.blocks.pop();
    }

    /// The expression an attribute written directly in `block` holds.
    fn value_of<'t>(&self, block: Node<'t>, name: &str) -> Option<Node<'t>> {
        body_items(block)
            .into_iter()
            .find(|a| self.attribute_name(*a) == name)
            .and_then(attribute_value)
    }

    fn attribute_name(&self, node: Node) -> &str {
        if node.kind() != "attribute" {
            return "";
        }
        node.named_child(0).map_or("", |n| self.text(n))
    }

    /// Bind every name in `[a, b]`.
    fn bind_names(&mut self, list: Option<Node>) {
        let mut stack: Vec<Node> = list.into_iter().collect();
        while let Some(n) = stack.pop() {
            if n.kind() == "variable_expr" {
                self.bound.push(self.text(n).to_string());
            }
            let mut c = n.walk();
            stack.extend(n.named_children(&mut c));
        }
    }

    fn attribute(&mut self, node: Node) {
        let (Some(key), Some(value)) = (node.named_child(0), attribute_value(node))
        else {
            return self.walk_children(node);
        };
        let name = self.text(key).to_string();
        let kinds: Vec<&str> = self
            .blocks
            .iter()
            .map(|b| b.first().map_or("", String::as_str))
            .collect();
        let owner = self.blocks.first().map(|b| b.join("::"));
        let owner = owner.unwrap_or_default();
        match (kinds.as_slice(), name.as_str()) {
            (["locals"], _) => self.define(node, None, format!("local::{name}")),
            // Where a declaration moved from, and what a statement imports
            // or drops, are no uses.
            (["moved"], _) | (["removed"], "from") | (["import"], "to") => return,
            // Names of the resource's own arguments.
            ([_, "lifecycle"], "ignore_changes") => return,
            (["provider"], "alias") => {
                if let Some(alias) = self.literal(value)
                    && let Some(block) = self.facts.definitions.last()
                {
                    self.hcl.aliases.push((block.start_byte, alias));
                }
            }
            (["module"], "source") | (["run", "module"], "source") => {
                if let Some(source) = self.literal(value) {
                    self.hcl.sources.push((owner, source));
                }
            }
            (["module"] | ["run"], "providers") => return self.providers(value),
            (["provider"], _) => {}
            ([_], "provider") if self.kind != HclKind::File => {
                return self.provider(value);
            }
            (["module"], k) if !MODULE_META.contains(&k) => {
                self.name(key, vec![format!("variable::{k}")], owner);
            }
            (["run", "variables"], k) => {
                self.name(key, vec![format!("variable::{k}")], owner);
            }
            // Terraform 0.11 quoted these; Packer still does.
            (_, "depends_on") | (["build"], "sources") => {
                for (n, s) in self.strings(value) {
                    self.quoted(n, &s);
                }
            }
            (["target"], "inherits") | (["group"], "targets") => {
                for (n, s) in self.strings(value) {
                    let targets = vec![format!("target::{s}"), format!("group::{s}")];
                    self.name(n, targets, String::new());
                }
            }
            (["target"], "contexts") => {
                for (n, s) in self.strings(value) {
                    if let Some(t) = s.strip_prefix("target:") {
                        self.name(n, vec![format!("target::{t}")], String::new());
                    }
                }
            }
            _ => {}
        }
        self.walk(value);
    }

    /// The literal strings in an expression.
    fn strings<'t>(&self, value: Node<'t>) -> Vec<(Node<'t>, String)> {
        let mut out = Vec::new();
        let mut stack = vec![value];
        while let Some(n) = stack.pop() {
            if n.kind() == "string_lit" {
                out.push((n, self.text(n).trim_matches('"').to_string()));
                continue;
            }
            let mut c = n.walk();
            let mut below: Vec<Node> = n.named_children(&mut c).collect();
            below.reverse();
            stack.extend(below);
        }
        out
    }

    /// The string an expression is, when it holds no `${…}`.
    fn literal(&self, value: Node) -> Option<String> {
        let t = self.text(value).trim();
        let inner = t.strip_prefix('"')?.strip_suffix('"')?;
        (!inner.contains(['"', '$', '%'])).then(|| inner.to_string())
    }

    /// An address written as a string: `"aws_vpc.main"`.
    fn quoted(&mut self, node: Node, address: &str) {
        let parts: Vec<(u32, String)> = address
            .split('.')
            .map(|p| (node.start_byte() as u32, p.to_string()))
            .collect();
        self.address(node, &parts);
    }

    /// `providers = { aws.src = aws.west }`: the values name providers.
    fn providers(&mut self, value: Node) {
        let mut stack = vec![value];
        while let Some(n) = stack.pop() {
            let mut c = n.walk();
            if n.kind() == "object_elem" {
                if let Some(v) = n.named_children(&mut c).nth(1) {
                    self.provider(v);
                }
                continue;
            }
            stack.extend(n.named_children(&mut c));
        }
    }

    /// `aws`, `aws.west` or the older `"aws.west"` as a provider.
    fn provider(&mut self, value: Node) {
        let written = self.text(value).trim().trim_matches('"');
        let end = written.find('[').unwrap_or(written.len());
        let name = &written[..end];
        if !name.is_empty() && name.split('.').all(is_name) {
            let target = format!("provider::{name}");
            self.name(value, vec![target], String::new());
        }
    }

    /// `var.region`, `aws_vpc.main[0].id`: the names after the first one,
    /// read from the source, as the grammar hangs them on whatever operator
    /// stands before.
    fn traversal(&mut self, node: Node) {
        let mut parts = vec![(node.start_byte() as u32, self.text(node).to_string())];
        let mut at = node.end_byte();
        while parts.len() < 3 {
            match self.source.get(at) {
                Some(b'.') => {
                    let start = at + 1;
                    let len = self.source[start..]
                        .iter()
                        .take_while(|b| {
                            b.is_ascii_alphanumeric()
                                || matches!(b, b'_' | b'-')
                                || **b >= 0x80
                        })
                        .count();
                    let Ok(word) = std::str::from_utf8(&self.source[start..start + len])
                    else {
                        break;
                    };
                    at = start + len;
                    if word.is_empty() {
                        // `.*`
                        if self.source.get(at) != Some(&b'*') {
                            break;
                        }
                        at += 1;
                    } else if !word.starts_with(|c: char| c.is_ascii_digit()) {
                        parts.push((start as u32, word.to_string()));
                    }
                }
                Some(b'[') => match closing_bracket(self.source, at) {
                    Some(end) => at = end,
                    None => break,
                },
                _ => break,
            }
        }
        if self.bound.contains(&parts[0].1) {
            return;
        }
        self.address(node, &parts);
    }

    /// Record what `parts` (each with its byte) name.
    fn address(&mut self, node: Node, parts: &[(u32, String)]) {
        let part = |i: usize| parts.get(i).map(|(_, p)| p.as_str());
        let test = self.kind == HclKind::Test;
        // A test's `run` block reads the module it runs.
        let run = match self.blocks.first() {
            Some(b) if test && b.first().is_some_and(|t| t == "run") => b.join("::"),
            _ => String::new(),
        };
        let Some(first) = part(0) else { return };
        let Some(second) = part(1) else {
            // Docker Bake reads its variables by their names alone.
            if self.kind == HclKind::File {
                self.name(node, vec![format!("{BARE}variable::{first}")], run);
            }
            return;
        };
        let mut through_output = None;
        let targets = match first {
            "each" | "count" | "self" | "path" | "terraform"
                if self.kind != HclKind::File =>
            {
                return;
            }
            "var" => vec![format!("variable::{second}")],
            "local" => vec![format!("local::{second}")],
            "output" if test => vec![format!("output::{second}")],
            "module" | "run" => {
                through_output = parts.get(2);
                vec![format!("{first}::{second}")]
            }
            "data" | "ephemeral" | "list" | "action" => match part(2) {
                Some(third) => vec![format!("{first}::{second}::{third}")],
                None => return,
            },
            _ if matches!(self.kind, HclKind::Module | HclKind::Test) => {
                vec![format!("resource::{first}::{second}")]
            }
            _ => part(2)
                .map(|third| format!("{first}::{second}::{third}"))
                .into_iter()
                .chain([format!("{first}::{second}")])
                .collect(),
        };
        if let Some((byte, output)) = through_output {
            self.hcl.refs.push(HclRef {
                line: node.start_position().row as u32 + 1,
                byte: *byte,
                targets: vec![format!("output::{output}")],
                through: format!("{first}::{second}"),
            });
        }
        self.name(node, targets, run);
    }

    fn name(&mut self, node: Node, targets: Vec<String>, through: String) {
        self.hcl.refs.push(HclRef {
            line: node.start_position().row as u32 + 1,
            byte: node.start_byte() as u32,
            targets,
            through,
        });
    }

    fn define(&mut self, node: Node, simple_name: Option<String>, qn: String) {
        self.facts.definitions.push(DefRecord {
            simple_name: simple_name.unwrap_or_else(|| qn.clone()),
            qualified_name: qn,
            variant: DefVariant::FreeFunction,
            start_line: (node.start_position().row as u32) + 1,
            end_line: (node.end_position().row as u32) + 1,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes: Vec::new(),
            ..Default::default()
        });
    }

    fn record_call(&mut self, node: Node) {
        // function_call has identifier as first child
        if let Some(func_node) = node.child(0)
            && func_node.kind() == "identifier"
        {
            let func = self.text(func_node).to_string();
            if !func.is_empty() {
                self.facts.references.push(RefRecord {
                    name: func,
                    receiver_hint: String::new(),
                    site_line: (node.start_position().row as u32) + 1,
                    site_byte: node.start_byte() as u32,
                    ..Default::default()
                });
            }
        }
    }
}

/// A letter or `_`, then letters, digits, `_` and `-`.
fn is_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
}

/// The attributes and blocks written directly in `block`.
fn body_items(block: Node) -> Vec<Node> {
    let mut c = block.walk();
    let Some(body) = block.children(&mut c).find(|n| n.kind() == "body") else {
        return Vec::new();
    };
    let mut c = body.walk();
    body.named_children(&mut c)
        .filter(|n| matches!(n.kind(), "attribute" | "block"))
        .collect()
}

fn attribute_value(attribute: Node) -> Option<Node> {
    let mut c = attribute.walk();
    attribute
        .named_children(&mut c)
        .find(|n| n.kind() == "expression")
}

/// The byte after the `]` that closes the `[` at `open`, on its line.
fn closing_bracket(source: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut quoted = false;
    let mut i = open;
    while let Some(&b) = source.get(i) {
        match b {
            b'\n' => return None,
            b'\\' if quoted => i += 1,
            b'"' => quoted = !quoted,
            b'[' if !quoted => depth += 1,
            b']' if !quoted => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_hcl::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        HclPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.tf"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn plugin_loads() {
        let plugin = HclPlugin;
        assert_eq!(plugin.id(), "hcl");
        assert!(plugin.extensions().contains(&".tf"));
    }

    #[test]
    fn extracts_blocks() {
        let src = "resource \"aws_s3_bucket\" \"my_bucket\" { bucket = \"my-bucket\" }\n";
        let f = extract(src);
        assert!(
            !f.definitions.is_empty(),
            "should extract block definitions"
        );
    }

    #[test]
    fn extracts_module_blocks() {
        let src = "module \"vpc\" { source = \"./modules/vpc\" }\n";
        let f = extract(src);
        assert!(
            !f.definitions.is_empty(),
            "should extract module definitions"
        );
    }

    /// A block is named by its whole label path, so a function call
    /// sharing its last label (`upper("a")`) never names it.
    #[test]
    fn a_block_is_named_by_its_label_path() {
        let f = extract(
            "resource \"aws_s3_bucket\" \"upper\" {}\nfunction \"tags\" {\n  result = []\n}\nlocals {\n  x = upper(\"a\")\n}\n",
        );
        let names: Vec<(&str, &str)> = f
            .definitions
            .iter()
            .map(|d| (d.simple_name.as_str(), d.qualified_name.as_str()))
            .collect();
        assert_eq!(
            names,
            vec![
                (
                    "resource::aws_s3_bucket::upper",
                    "resource::aws_s3_bucket::upper"
                ),
                ("tags", "function::tags"),
                ("local::x", "local::x"),
            ]
        );
        assert!(f.references.iter().any(|r| r.name == "upper"));
    }
}
