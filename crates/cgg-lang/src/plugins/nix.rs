//! Nix plugin — callable extraction.
//!
//! Nix is lambda-based: a "function" is a `function_expression`
//! (`x: body` or `{ a, b }: body`). Most named functions show up as
//! `binding`s in a `let`/`rec`/attrset where the right-hand side is a
//! `function_expression`. Calls are `apply_expression` (juxtaposition
//! is application; `f x` applies `f` to `x`). The built-in `import`
//! is a regular function — we surface it as an import record. A file
//! whose own expression is a function (a module, a package, an overlay)
//! is a callable too, named by the end of its path. What each name holds is
//! read by [`super::nix_sets`].

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use tree_sitter::{Node, Tree};

use super::nix_sets;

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
        ctx: &crate::ExtractCtx<'_>,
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
            calls: HashMap::new(),
            exposed: HashSet::new(),
        };
        w.collect_names(tree.root_node());
        let file_def = w.record_file(tree.root_node(), path);
        w.walk(tree.root_node());
        let calls = w.calls;
        facts.nix = Some(Box::new(nix_sets::Reader::read(
            tree.root_node(),
            source,
            &calls,
            ctx.reference_sites,
            file_def,
        )));
        facts
    }

    fn parse_source(&self, _path: &Path, source: &[u8]) -> Option<Vec<u8>> {
        nix_sets::pipe_rewrite(source)
    }
}

/// The name of a file's own callable: the file's, with its directory's when
/// that is what tells it apart (`git/default.nix`).
fn file_name(path: &Path) -> String {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
    let file = name(path).unwrap_or_default();
    match path.parent().and_then(name) {
        Some(dir) if file == "default.nix" => format!("{dir}/{file}"),
        _ => file,
    }
}

/// Names the file's own callable by where it sits in the tree
/// ([`FileFacts::root_path`]), whatever directory the run started in.
pub fn name_file(facts: &mut FileFacts) {
    let name = file_name(Path::new(&*facts.path_below_root()));
    for d in &mut facts.definitions {
        if d.attributes.iter().any(|a| a == cgg_core::NIX_FILE_ATTR) {
            d.simple_name.clone_from(&name);
            d.qualified_name.clone_from(&name);
        }
    }
}

struct NixWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    /// `helpers = import ./lib.nix;`: names bound to an imported file, by
    /// the path written. Read for `with helpers;` and `inherit (helpers)
    /// f;`. A name bound twice to different files names neither.
    import_aliases: Vec<(String, Option<String>)>,
    /// The site byte of each recorded call, by its callee node.
    calls: HashMap<usize, u32>,
    /// The names some set of the file takes with `inherit x;`: a `let`
    /// function of that name is an attribute as well.
    exposed: HashSet<&'a str>,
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

    /// Reads, ahead of the walk, [`Self::import_aliases`] and
    /// [`Self::exposed`].
    fn collect_names(&mut self, root: Node) {
        let mut aliases: Vec<(String, Option<String>)> = Vec::new();
        let mut cursor = root.walk();
        // The kinds of the nodes around the current one.
        let mut around: Vec<&str> = Vec::new();
        loop {
            let n = cursor.node();
            match n.kind() {
                "binding" => {
                    if let (Some(path), Some(value)) = (
                        n.child_by_field_name("attrpath"),
                        n.child_by_field_name("expression"),
                    ) && let Some(target) = self.imported_path(value)
                    {
                        let name = self.text(path).to_string();
                        match aliases.iter_mut().find(|(k, _)| *k == name) {
                            Some((_, p)) if p.as_deref() != Some(target.as_str()) => {
                                *p = None
                            }
                            Some(_) => {}
                            None => aliases.push((name, Some(target))),
                        }
                    }
                }
                // Not one of a `let`: it is in a `binding_set`.
                "inherit" if around.iter().rev().nth(1) != Some(&"let_expression") => {
                    if let Some(names) = n.child_by_field_name("attrs") {
                        for a in nix_sets::attrs(names) {
                            self.exposed.insert(nix_sets::attr_name(a, self.source));
                        }
                    }
                }
                _ => {}
            }
            if cursor.goto_first_child() {
                around.push(n.kind());
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    self.import_aliases = aliases;
                    return;
                }
                around.pop();
            }
        }
    }

    /// The callable a file whose own expression is a function is: its start
    /// byte.
    fn record_file(&mut self, root: Node, path: &Path) -> Option<u32> {
        let e = root.child_by_field_name("expression")?;
        let function = nix_sets::function_of(e)?;
        let name = file_name(path);
        let signature = match function.child_by_field_name("body") {
            Some(b) => &self.source[function.start_byte()..b.start_byte()],
            None => &[],
        };
        let signature = String::from_utf8_lossy(signature);
        let at = e.start_byte() as u32;
        self.facts.definitions.push(DefRecord {
            simple_name: name.clone(),
            qualified_name: name,
            variant: DefVariant::FreeFunction,
            start_line: (e.start_position().row as u32) + 1,
            end_line: (e.end_position().row as u32) + 1,
            start_byte: at,
            end_byte: e.end_byte() as u32,
            signature_hint: signature.split_whitespace().collect::<Vec<_>>().join(" "),
            attributes: vec![cgg_core::NIX_FILE_ATTR.to_string()],
            ..Default::default()
        });
        Some(at)
    }

    /// The paths of `imports = [ ./a.nix <home-manager/nixos> ];`.
    fn record_modules(&mut self, binding: Node) {
        let (Some(path), Some(e)) = (
            binding.child_by_field_name("attrpath"),
            binding.child_by_field_name("expression"),
        ) else {
            return;
        };
        if !nix_sets::lists_modules(path, self.source) {
            return;
        }
        let mut modules = Vec::new();
        nix_sets::elements(e, &mut modules);
        for m in modules {
            if !matches!(m.kind(), "path_expression" | "spath_expression") {
                continue;
            }
            self.facts.imports.push(ImportRecord {
                scope: None,
                kind: "import".into(),
                path: self.text(m).trim_matches(['<', '>']).to_string(),
                alias: String::new(),
                site_line: (m.start_position().row as u32) + 1,
                site_byte: m.start_byte() as u32,
            });
        }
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
                if self
                    .binding_value(node)
                    .is_some_and(|rhs| nix_sets::function_of(rhs).is_some())
                {
                    self.record_function_binding(node);
                }
                self.record_modules(node);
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
                if !curried && let Some(head) = nix_sets::callee(node) {
                    self.record_call(node, head);
                }
                self.walk_children(node);
                return;
            }
            "binary_expression" => {
                // `x |> f a` applies `f a`, a call already recorded.
                if let Some(f) = nix_sets::pipe_function(node, self.source)
                    && let Some(head) = nix_sets::callee(f)
                    && !matches!(f.kind(), "apply_expression")
                {
                    self.record_call(f, head);
                }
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
        let name = self.path_text(attrpath);
        if name.is_empty() {
            return;
        }
        let private = in_let(node) && !self.exposed.contains(name.as_str());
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
            qualified = format!("{}.{qualified}", self.path_text(path));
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
            // Only the `let` it is written in sees it.
            attributes: match private {
                true => vec![cgg_core::NESTED_FN_ATTR.to_string()],
                false => Vec::new(),
            },
            ..Default::default()
        });
    }

    /// An attribute path as a name: `a.b`, `"b"` being `b`.
    fn path_text(&self, attrpath: Node) -> String {
        let names: Vec<&str> = nix_sets::attrs(attrpath)
            .into_iter()
            .map(|a| nix_sets::attr_name(a, self.source))
            .collect();
        names.join(".")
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

    /// A call of `head`, by the expression `call` that applies it.
    fn record_call(&mut self, call: Node, head: Node) {
        let (name, receiver) = match head.kind() {
            "variable_expression" => (self.text(head).to_string(), String::new()),
            "select_expression" => {
                // a.b.c: the last attribute is the name, the rest the
                // receiver.
                let Some(path) = head.child_by_field_name("attrpath") else {
                    return;
                };
                let attrs = nix_sets::attrs(path);
                let Some(last) = attrs.last().filter(|a| nix_sets::is_static(**a)) else {
                    return;
                };
                let end = match attrs.iter().rev().nth(1) {
                    Some(a) => a.end_byte(),
                    None => head
                        .child_by_field_name("expression")
                        .map_or(head.start_byte(), |e| e.end_byte()),
                };
                let receiver = &self.source[head.start_byte()..end];
                (
                    nix_sets::attr_name(*last, self.source).to_string(),
                    String::from_utf8_lossy(receiver).into_owned(),
                )
            }
            _ => return,
        };
        if name.is_empty() {
            return;
        }
        let (site_line, site_byte) = (
            (call.start_position().row as u32) + 1,
            call.start_byte() as u32,
        );
        // import is a built-in: surface as import record.
        if name == "import" && receiver.is_empty() {
            // The innermost application's argument: `import ./h.nix {
            // … }` applies the imported file to the set.
            let target = nix_sets::loaded_argument(call, "import")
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
                    site_line,
                    site_byte,
                });
            }
            return;
        }
        self.calls.insert(head.id(), site_byte);
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: receiver,
            site_line,
            site_byte,
            ..Default::default()
        });
    }
}

/// Whether a binding is one of a `let … in`.
fn in_let(binding: Node) -> bool {
    binding
        .parent()
        .and_then(|set| set.parent())
        .is_some_and(|p| p.kind() == "let_expression")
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
