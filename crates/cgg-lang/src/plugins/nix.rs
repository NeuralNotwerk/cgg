//! Nix plugin — callable extraction.
//!
//! Nix is lambda-based: a "function" is a `function_expression`
//! (`x: body` or `{ a, b }: body`). Most named functions show up as
//! `binding`s in a `let`/`rec`/attrset where the right-hand side is a
//! `function_expression`. Calls are `apply_expression` (juxtaposition
//! is application; `f x` applies `f` to `x`). The built-in `import`
//! is a regular function — we surface it as an import record.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct NixPlugin;

impl LanguagePlugin for NixPlugin {
    fn id(&self) -> &'static str {
        "nix"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".nix"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_nix::LANGUAGE.into()
    }

    fn extract(
        &self,
        _ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "nix");
        let mut w = NixWalker {
            source,
            facts: &mut facts,
            import_aliases: Vec::new(),
        };
        w.collect_import_aliases(tree.root_node());
        w.walk(tree.root_node());
        facts
    }
}

struct NixWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    /// `helpers = import ./lib.nix;`: names bound to an imported file, by
    /// the path written. Read for `with helpers;` and `inherit (helpers)
    /// f;`. A name bound twice to different files names neither.
    import_aliases: Vec<(String, Option<String>)>,
}

/// A `with` whose environment is an imported file (`with import ./f.nix;`,
/// `with helpers;`): the file's attributes are in scope by bare name over
/// the body, and only there. Not an include: a plain `import` brings no
/// name into scope.
pub const WITH_IMPORT_KIND: &str = "nix-with";
/// `inherit (import ./f.nix) a;` (or through a name bound to the import):
/// the file's attribute `a` is in scope by bare name, recorded once per
/// name in the import's `alias`.
pub const INHERIT_IMPORT_KIND: &str = "nix-inherit";

impl<'a> NixWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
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

    /// The file an expression imports: `import ./f.nix` (with or without
    /// arguments: `import ./f.nix { }`), parenthesized or not, or a name
    /// bound to one.
    fn imported_path(&self, mut e: Node) -> Option<String> {
        for _ in 0..8 {
            match e.kind() {
                "parenthesized_expression" => e = e.child_by_field_name("expression")?,
                "apply_expression" => {
                    let f = e.child_by_field_name("function")?;
                    let is_import = f.kind() == "variable_expression"
                        && f.child_by_field_name("name")
                            .is_some_and(|n| self.text(n) == "import");
                    if is_import {
                        let target = self.text(e.child_by_field_name("argument")?).trim();
                        let target = target
                            .trim_matches(|c: char| c == '<' || c == '>' || c == '"');
                        return (!target.is_empty()).then(|| target.to_string());
                    }
                    e = f;
                }
                "variable_expression" => {
                    let name = self.text(e.child_by_field_name("name")?);
                    return self
                        .import_aliases
                        .iter()
                        .find(|(n, _)| n == name)
                        .and_then(|(_, p)| p.clone());
                }
                _ => return None,
            }
        }
        None
    }

    fn collect_import_aliases(&mut self, root: Node) {
        let mut stack = vec![root];
        let mut found: Vec<(String, Option<String>)> = Vec::new();
        while let Some(n) = stack.pop() {
            if n.kind() == "binding"
                && let (Some(path), Some(value)) = (
                    n.child_by_field_name("attrpath"),
                    n.child_by_field_name("expression"),
                )
                && let Some(target) = self.imported_path(value)
            {
                let name = self.text(path).to_string();
                match found.iter_mut().find(|(k, _)| *k == name) {
                    Some((_, p)) if p.as_deref() != Some(target.as_str()) => *p = None,
                    Some(_) => {}
                    None => found.push((name, Some(target))),
                }
            }
            let mut c = n.walk();
            stack.extend(n.named_children(&mut c));
        }
        self.import_aliases = found;
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "with_expression" => {
                if let (Some(env), Some(body)) = (
                    node.child_by_field_name("environment"),
                    node.child_by_field_name("body"),
                ) && let Some(path) = self.imported_path(env)
                {
                    self.facts.imports.push(ImportRecord {
                        scope: Some((body.start_byte() as u32, body.end_byte() as u32)),
                        kind: WITH_IMPORT_KIND.into(),
                        path,
                        alias: String::new(),
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                    });
                }
            }
            "inherit_from" => {
                if let (Some(e), Some(attrs)) = (
                    node.child_by_field_name("expression"),
                    node.child_by_field_name("attrs"),
                ) && let Some(path) = self.imported_path(e)
                {
                    let mut c = attrs.walk();
                    for a in attrs
                        .named_children(&mut c)
                        .filter(|a| a.kind() == "identifier")
                    {
                        self.facts.imports.push(ImportRecord {
                            scope: None,
                            kind: INHERIT_IMPORT_KIND.into(),
                            path: path.clone(),
                            alias: self.text(a).to_string(),
                            site_line: (a.start_position().row as u32) + 1,
                            site_byte: a.start_byte() as u32,
                        });
                    }
                }
            }
            _ => {}
        }
        match node.kind() {
            "binding" => {
                if let Some(rhs) = self.binding_value(node)
                    && rhs.kind() == "function_expression"
                {
                    self.record_function_binding(node);
                }
                self.walk_children(node);
                return;
            }
            "apply_expression" => {
                // `f a b` is `(f a) b`: one call, recorded at the
                // outermost application.
                let curried = node.parent().is_some_and(|p| {
                    p.kind() == "apply_expression"
                        && p.child_by_field_name("function") == Some(node)
                });
                if !curried {
                    self.record_call(node);
                }
                self.walk_children(node);
                return;
            }
            _ => {}
        }
        self.walk_children(node);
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

    fn binding_value<'n>(&self, node: Node<'n>) -> Option<Node<'n>> {
        // binding: attrpath = <value>;
        // Iterate past attrpath and `=` to find the value node.
        let mut c = node.walk();
        let mut seen_eq = false;
        if c.goto_first_child() {
            loop {
                let n = c.node();
                if seen_eq && n.is_named() {
                    return Some(n);
                }
                if n.kind() == "=" {
                    seen_eq = true;
                }
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
        None
    }

    fn record_function_binding(&mut self, node: Node) {
        let Some(attrpath) = self.child_kind(node, "attrpath") else {
            return;
        };
        let name = self.text(attrpath).to_string();
        if name.is_empty() {
            return;
        }
        // `nodes = { machine = …; }` is `nodes.machine = …;` written
        // nested: the qualified name is the whole attribute path, so both
        // spellings name the callable alike. The simple name stays the
        // binding's own attrpath, which is what a call selects by.
        let mut qualified = name.clone();
        let mut cur = node;
        while let Some(parent) = self.enclosing_attrset_binding(cur) {
            let Some(path) = self.child_kind(parent, "attrpath") else {
                break;
            };
            qualified = format!("{}.{qualified}", self.text(path));
            cur = parent;
        }
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: name,
            qualified_name: qualified,
            variant: DefVariant::FreeFunction,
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

    /// The binding whose value is the attribute set holding `binding`
    /// (`binding → binding_set → attrset_expression → binding`), if any.
    fn enclosing_attrset_binding<'n>(&self, binding: Node<'n>) -> Option<Node<'n>> {
        let set = binding.parent().filter(|p| p.kind() == "binding_set")?;
        let attrs = set.parent().filter(|p| {
            matches!(p.kind(), "attrset_expression" | "rec_attrset_expression")
        })?;
        let outer = attrs.parent().filter(|p| p.kind() == "binding")?;
        (self.binding_value(outer)? == attrs).then_some(outer)
    }

    fn record_call(&mut self, node: Node) {
        // Curried application: descend left until callee is a variable/select.
        let mut cur = node;
        let mut depth_guard = 0;
        while depth_guard < 64 {
            let Some(first) = cur.child(0) else { break };
            if first.kind() == "apply_expression" {
                cur = first;
                depth_guard += 1;
                continue;
            }
            let (name, receiver) = match first.kind() {
                "variable_expression" => {
                    let n = self
                        .child_kind(first, "identifier")
                        .map(|n| self.text(n).to_string())
                        .unwrap_or_default();
                    (n, String::new())
                }
                "select_expression" => {
                    // a.b.c: take last identifier as name, prefix as receiver.
                    let text = self.text(first);
                    if let Some(idx) = text.rfind('.') {
                        (text[idx + 1..].to_string(), text[..idx].to_string())
                    } else {
                        (text.to_string(), String::new())
                    }
                }
                _ => return,
            };
            if name.is_empty() {
                return;
            }

            // import is a built-in: surface as import record.
            if name == "import" && receiver.is_empty() {
                // The innermost application's argument: `import ./h.nix {
                // … }` applies the imported file to the set.
                let target = cur
                    .child(1)
                    .map(|n| self.text(n).trim().to_string())
                    .unwrap_or_default();
                if !target.is_empty() {
                    self.facts.imports.push(ImportRecord {
                        scope: None,
                        kind: "import".into(),
                        path: target
                            .trim_matches(|c: char| c == '<' || c == '>' || c == '"')
                            .to_string(),
                        alias: String::new(),
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                    });
                }
                return;
            }

            self.facts.references.push(RefRecord {
                name,
                receiver_hint: receiver,
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
                ..Default::default()
            });
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_nix::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        NixPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/x.nix"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn function_bindings_are_defs() {
        let src = "let greet = name: \"Hi ${name}\"; add = a: b: a + b; x = 1; in greet \"x\"\n";
        let f = extract(src);
        let names: Vec<_> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert!(names.contains(&"greet"), "got: {names:?}");
        assert!(names.contains(&"add"), "got: {names:?}");
        // `x = 1` is not a function — should NOT be recorded as a callable.
        assert!(!names.contains(&"x"), "got: {names:?}");
    }

    #[test]
    fn a_nested_binding_is_qualified_by_its_attribute_path() {
        let src = "{ pkgs }: pkgs.testers.runNixOSTest {\n  nodes = {\n    machine = { pkgs, ... }: { };\n    other.box = { ... }: { };\n  };\n  nodes.flat = { ... }: { };\n  testScript = { nodes, ... }: \"x\";\n  data = { n = 1; f = let g = x: x; in g; };\n}\n";
        let f = extract(src);
        let q: Vec<(&str, &str)> = f
            .definitions
            .iter()
            .map(|d| (d.simple_name.as_str(), d.qualified_name.as_str()))
            .collect();
        assert!(q.contains(&("machine", "nodes.machine")), "{q:?}");
        assert!(q.contains(&("other.box", "nodes.other.box")), "{q:?}");
        assert!(q.contains(&("nodes.flat", "nodes.flat")), "{q:?}");
        assert!(q.contains(&("testScript", "testScript")), "{q:?}");
        // A `let` inside a value is not an attribute path.
        assert!(q.contains(&("g", "g")), "{q:?}");
    }

    #[test]
    fn apply_is_a_call() {
        let src = "let f = x: x; in f 42\n";
        let f = extract(src);
        assert!(
            f.references.iter().any(|r| r.name == "f"),
            "refs: {:?}",
            f.references
        );
    }

    #[test]
    fn import_captured() {
        let src = "let pkgs = import <nixpkgs> {}; in pkgs\n";
        let f = extract(src);
        assert!(
            f.imports.iter().any(|i| i.path == "nixpkgs"),
            "imports: {:?}",
            f.imports
        );
    }
}
