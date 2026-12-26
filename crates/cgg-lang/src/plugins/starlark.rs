//! Starlark plugin — callable extraction. Starlark is the language
//! used in Bazel/Buck/Pants `BUILD` and `.bzl` files. Syntactically a
//! Python subset, so the walker tracks `def`, `call`, and the
//! `load("//path:file.bzl", "symbol")` directive.

use crate::LanguagePlugin;
use cgg_core::{
    DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, VALUE_REF_HINT,
    ids::FileId,
};
use std::collections::HashMap;
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct StarlarkPlugin;

impl LanguagePlugin for StarlarkPlugin {
    fn id(&self) -> &'static str {
        "starlark"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".bzl", ".star", ".bazel"]
    }
    fn filenames(&self) -> &'static [&'static str] {
        &["BUILD", "BUILD.bazel", "WORKSPACE", "BUCK"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_starlark::LANGUAGE.into()
    }

    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            value_refs: true,
            ..Default::default()
        }
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "starlark");
        let mut w = StarlarkWalker {
            source,
            facts: &mut facts,
            ctx: *ctx,
            loaded: HashMap::new(),
        };
        w.walk(tree.root_node());
        let loaded = w.loaded;
        retain_scoped_value_refs(&mut facts, &loaded, tree, source);
        let mut names = super::starlark_names::collect(
            tree.root_node(),
            source,
            path.file_name().and_then(|n| n.to_str()),
        );
        // Of the names read as values, those a reference was kept for.
        let kept: std::collections::HashSet<u32> = facts
            .references
            .iter()
            .filter(|r| r.receiver_hint == VALUE_REF_HINT)
            .map(|r| r.site_byte)
            .collect();
        names
            .values
            .retain(|v| v.receiver_len > 0 || kept.contains(&v.site_byte));
        facts.starlark = Some(Box::new(names));
        facts
    }
}

/// Keep a function value only where the file says it can be one: a bare
/// name the file defines or `load`s (recorded under the name it has in the
/// loaded file), not hidden by a parameter or local at the site. Any other
/// name in a value position is data (`srcs = SRCS`, `ctx.attr.deps`).
fn retain_scoped_value_refs(
    facts: &mut FileFacts,
    loaded: &HashMap<String, String>,
    tree: &Tree,
    source: &[u8],
) {
    if !facts
        .references
        .iter()
        .any(|r| r.receiver_hint == VALUE_REF_HINT)
    {
        return;
    }
    let locals = crate::locals::collect("starlark", tree, source);
    let defs = &facts.definitions;
    // A nested `def f` binds `f` in the function around it: that binding is
    // the function.
    let hidden = |name: &str, site: u32| {
        locals.iter().any(|l| {
            l.name == name
                && l.start_byte <= site
                && site < l.end_byte
                && (l.param
                    || !defs.iter().any(|d| {
                        d.simple_name == name
                            && l.decl_byte < d.start_byte
                            && d.end_byte <= l.end_byte
                    }))
        })
    };
    facts.references.retain_mut(|r| {
        if r.receiver_hint != VALUE_REF_HINT {
            return true;
        }
        if r.receiver_module.is_some() || hidden(&r.name, r.site_byte) {
            return false;
        }
        if defs.iter().any(|d| d.simple_name == r.name) {
            return true;
        }
        // A loaded `NAMES` or `NameInfo` is a constant or a provider.
        match loaded.get(&r.name) {
            Some(original)
                if original
                    .trim_start_matches('_')
                    .starts_with(|c: char| c.is_ascii_lowercase()) =>
            {
                r.name.clone_from(original);
                true
            }
            _ => false,
        }
    });
}

struct StarlarkWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    ctx: crate::ExtractCtx<'a>,
    /// The names `load` binds: the local name and the name loaded.
    loaded: HashMap<String, String>,
}

impl<'a> StarlarkWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "function_definition" => {
                self.record_function(node);
                self.walk_children(node);
                return;
            }
            "call" => {
                self.record_call(node);
                self.walk_children(node);
                return;
            }
            // `handlers = {"a": _a}`, `return _f`, `def f(cb = _g)`: a
            // function named as a value outside any call.
            "assignment" => self.record_value(node.child_by_field_name("right")),
            "return_statement" => self.record_value(node.named_child(0)),
            "default_parameter" => self.record_value(node.child_by_field_name("value")),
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

    fn record_function(&mut self, node: Node) {
        let name = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "identifier")
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        if name.is_empty() {
            return;
        }
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: name.clone(),
            qualified_name: name,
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

    /// The functions the value `v` names. A call is left to its own turn.
    fn record_value(&mut self, v: Option<Node>) {
        if let Some(v) = v.filter(|v| {
            matches!(
                v.kind(),
                "identifier"
                    | "dictionary"
                    | "list"
                    | "tuple"
                    | "expression_list"
                    | "conditional_expression"
                    | "boolean_operator"
                    | "parenthesized_expression"
            )
        }) {
            let refs =
                super::registrar::capture_value_position(&self.ctx, v, self.source, "");
            self.facts.references.extend(refs);
        }
    }

    /// `load("x.bzl", "f", g = "h")` binds `f` and, for `h`, `g`.
    fn record_loaded_names(&mut self, args: Node) {
        let mut c = args.walk();
        let unquote = |n: Node| super::registrar::unquote(self.text(n));
        let names: Vec<(String, String)> = args
            .named_children(&mut c)
            .skip(1)
            .filter_map(|a| match a.kind() {
                "string" => Some((unquote(a), unquote(a))),
                "keyword_argument" => {
                    let local = a.child_by_field_name("name")?;
                    let name = a.child_by_field_name("value")?;
                    Some((self.text(local).to_string(), unquote(name)))
                }
                _ => None,
            })
            .collect();
        self.loaded.extend(names);
    }

    fn record_call(&mut self, node: Node) {
        let Some(callee) = node.child(0) else { return };
        let (name, receiver) = match callee.kind() {
            "identifier" => (self.text(callee).to_string(), String::new()),
            "attribute" => {
                // attribute: object . identifier
                let object = callee
                    .child(0)
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                let last = callee
                    .children(&mut callee.walk())
                    .filter(|c| c.kind() == "identifier")
                    .last();
                let name = last.map(|n| self.text(n).to_string()).unwrap_or_default();
                (name, object)
            }
            _ => return,
        };
        if name.is_empty() {
            return;
        }

        // `load("//path:file.bzl", "symbol", ...)` — record import for the bzl path.
        if name == "load" && receiver.is_empty() {
            if let Some(args) = node.child(1) {
                self.record_loaded_names(args);
            }
            if let Some(args) = node.child(1)
                && let Some(first_str) = args
                    .children(&mut args.walk())
                    .find(|c| c.kind() == "string")
            {
                let raw = self.text(first_str);
                let path = raw
                    .trim_matches(|c: char| c == '"' || c == '\'')
                    .to_string();
                if !path.is_empty() {
                    self.facts.imports.push(ImportRecord {
                        scope: None,
                        kind: "load".into(),
                        path,
                        alias: String::new(),
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                    });
                }
            }
            return;
        }

        // `rule(implementation = _impl)`: the functions handed to the call.
        let context = if receiver.is_empty() {
            name.clone()
        } else {
            format!("{receiver}.{name}")
        };
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: receiver,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            ..Default::default()
        });
        super::registrar::capture(&self.ctx, node, self.source, &context)
            .into_facts(self.facts);
        let values =
            super::registrar::capture_value_refs(&self.ctx, node, self.source, &context);
        self.facts.references.extend(values);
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
        p.set_language(&tree_sitter_starlark::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        StarlarkPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/x.bzl"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn def_and_call() {
        let src =
            "def my_macro(name):\n    java_helper(name = name)\nmy_macro(name = 'foo')\n";
        let f = extract(src);
        assert!(f.definitions.iter().any(|d| d.simple_name == "my_macro"));
        assert!(f.references.iter().any(|r| r.name == "java_helper"));
        assert!(f.references.iter().any(|r| r.name == "my_macro"));
    }

    #[test]
    fn load_captured_as_import() {
        let src = "load(\"//common:macros.bzl\", \"java_helper\")\n";
        let f = extract(src);
        assert!(
            f.imports
                .iter()
                .any(|i| i.path == "//common:macros.bzl" && i.kind == "load"),
            "imports: {:?}",
            f.imports
        );
    }

    #[test]
    fn attribute_call() {
        let src = "native.cc_library(name = 'x')\n";
        let f = extract(src);
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "cc_library" && r.receiver_hint == "native"),
            "refs: {:?}",
            f.references
        );
    }

    /// Functions named as values: a rule's `implementation`, a transition
    /// nested in `attrs`, a dispatch table, a `return`, a loaded one under
    /// the name its file gives it. A parameter of that name, a constant and
    /// an attribute read are data.
    #[test]
    fn function_values_are_references() {
        let f = extract(
            "load(\"//:b.bzl\", \"loaded_impl\", renamed = \"orig_impl\", \"SRCS\", \"FooInfo\")\n\
             def _impl(ctx):\n    run(ctx.attr.deps, helper)\n    return helper\n\
             def helper():\n    pass\n\
             def shadowed(helper):\n    foo(x = helper)\n\
             r = rule(implementation = _impl, attrs = {\"a\": attr.label(cfg = helper)}, xs = SRCS, p = [FooInfo])\n\
             s = rule(implementation = loaded_impl)\n\
             t = rule(implementation = renamed)\n\
             table = {\"a\": helper}\n",
        );
        let values: Vec<(&str, u32)> = f
            .references
            .iter()
            .filter(|r| r.receiver_hint == VALUE_REF_HINT)
            .map(|r| (r.name.as_str(), r.site_line))
            .collect();
        assert_eq!(
            values,
            vec![
                ("helper", 3),
                ("helper", 4),
                ("_impl", 9),
                ("helper", 9),
                ("loaded_impl", 10),
                ("orig_impl", 11),
                ("helper", 12),
            ]
        );
    }
}
