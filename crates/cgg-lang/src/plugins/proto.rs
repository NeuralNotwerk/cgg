//! Protocol Buffers plugin — message/service topology extraction.
//!
//! Maps a `.proto` descriptor onto cgg's callable/edge model:
//!
//! * `message`, `enum`, and `service` declarations become definitions,
//!   qualified by `package` and the messages around them, as
//!   `package.Outer.Name`.
//! * Field types that name another message/enum become references
//!   (`message` → field-type message), so the message dependency graph
//!   shows up. Scalar field types (`string`, `int32`, …) are parsed as a
//!   different node and never produce references.
//! * `rpc` request/response types become references from the enclosing
//!   `service` (`service` → request/response message), giving the gRPC
//!   surface as service→message edges.
//!
//! Reference targets are the grammar's `message_or_enum_type` nodes, which
//! are emitted only for non-scalar types — so no primitive filtering is
//! needed. Each is kept as written with the scope it is written in, and
//! `cgg_resolve::idl_names` looks it up as protoc does.

use crate::LanguagePlugin;
use cgg_core::idl::{IdlFacts, IdlImport, IdlName, IdlRef};
use cgg_core::{DefRecord, DefVariant, FileFacts, RefRecord, ids::FileId};
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct ProtoPlugin;

impl LanguagePlugin for ProtoPlugin {
    fn id(&self) -> &'static str {
        "proto"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".proto"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &[]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_proto::LANGUAGE.into()
    }

    fn extract(
        &self,
        _ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "proto");
        let package = find_package(tree.root_node(), source);
        let mut w = ProtoWalker {
            source,
            scope: package.clone(),
            nesting: 0,
            in_def: false,
            idl: IdlFacts {
                package,
                ..IdlFacts::default()
            },
            facts: &mut facts,
        };
        w.walk(tree.root_node());
        let idl = w.idl;
        facts.idl = Some(Box::new(idl));
        facts
    }
}

fn find_package(root: Node, source: &[u8]) -> String {
    let mut c = root.walk();
    for child in root.children(&mut c) {
        if child.kind() == "package" {
            let mut cc = child.walk();
            for g in child.children(&mut cc) {
                if g.kind() == "full_ident" {
                    return g.utf8_text(source).unwrap_or("").to_string();
                }
            }
        }
    }
    String::new()
}

/// How deep messages nest before cgg stops naming them (protoc's own limit
/// is 32): each level's name holds all the ones around it.
const MAX_NESTING: u32 = 64;

struct ProtoWalker<'a> {
    source: &'a [u8],
    /// The package and the messages around the walk (`pkg.Outer`).
    scope: String,
    nesting: u32,
    /// Inside a definition: a type written outside one has no caller.
    in_def: bool,
    idl: IdlFacts,
    facts: &'a mut FileFacts,
}

impl<'a> ProtoWalker<'a> {
    fn text(&self, n: Node) -> &'a str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "message" => self.record(node, "message_name", "message"),
            "enum" => self.record(node, "enum_name", "enum"),
            "service" => self.record(node, "service_name", "service"),
            // Each `rpc` is a callable in its own right — it is the
            // thing a server implements and a client calls, and the
            // unit any cross-language link has to name. Recording
            // only the service leaves nothing to bind an
            // implementation to.
            "rpc" => self.record(node, "rpc_name", "rpc"),
            "message_or_enum_type" => self.record_ref(node),
            "import" => self.record_import(node),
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

    /// Record the definition `node` as `<package>.<messages around>.<name>`,
    /// an `rpc` as `Service.Rpc`, then what is written inside it.
    fn record(&mut self, node: Node, name_kind: &str, keyword: &str) {
        // The name node (e.g. `message_name`) wraps an identifier.
        let mut c = node.walk();
        let name = node
            .children(&mut c)
            .find(|n| n.kind() == name_kind)
            .map(|n| self.text(n).trim())
            .unwrap_or_default();
        if name.is_empty() || self.nesting >= MAX_NESTING {
            self.walk_children(node);
            return;
        }
        let qn = if self.scope.is_empty() {
            name.to_string()
        } else {
            format!("{}.{name}", self.scope)
        };
        self.facts.definitions.push(DefRecord {
            simple_name: name.to_string(),
            qualified_name: qn.clone(),
            variant: if keyword == "rpc" {
                DefVariant::InherentMethod
            } else {
                DefVariant::FreeFunction
            },
            start_line: (node.start_position().row as u32) + 1,
            end_line: (node.end_position().row as u32) + 1,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: format!("{keyword} {name}"),
            visibility: String::new(),
            attributes: Vec::new(),
            ..Default::default()
        });
        if matches!(keyword, "message" | "enum") {
            self.idl.names.push(IdlName {
                name: qn.clone(),
                start_byte: node.start_byte() as u32,
                extends: false,
            });
        }
        let outer = std::mem::replace(&mut self.scope, qn);
        let outer_def = std::mem::replace(&mut self.in_def, true);
        self.nesting += 1;
        self.walk_children(node);
        self.nesting -= 1;
        self.in_def = outer_def;
        self.scope = outer;
    }

    /// A field's, a map's or an rpc's type naming a message or an enum.
    fn record_ref(&mut self, node: Node) {
        let raw: String = self.text(node).split_whitespace().collect();
        let name = raw.rsplit('.').next().unwrap_or(&raw);
        if name.is_empty() || !self.in_def {
            return;
        }
        let scope = self.idl.scope(&self.scope);
        self.idl.refs.push(IdlRef {
            at: self.facts.references.len(),
            written: raw.clone(),
            scope,
        });
        self.facts.references.push(RefRecord {
            name: name.to_string(),
            receiver_hint: String::new(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            ..Default::default()
        });
    }

    fn record_import(&mut self, node: Node) {
        let Some(path) = node.child_by_field_name("path") else {
            return;
        };
        let path = self.text(path).trim_matches(['"', '\'']).to_string();
        let mut c = node.walk();
        let public = node.children(&mut c).any(|n| n.kind() == "public");
        self.idl.imports.push(IdlImport { path, public });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_proto::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        ProtoPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/a.proto"),
            &tree,
            src.as_bytes(),
        )
    }

    const SVC: &str = r#"syntax = "proto3";
package foo.bar;
message GetReq { string id = 1; Nested n = 2; repeated Item items = 3; }
message Nested { int32 x = 1; }
message Item { string sku = 1; }
enum Color { RED = 0; }
service Svc {
  rpc DoIt(GetReq) returns (Nested);
  rpc Stream(GetReq) returns (stream Item);
}
"#;

    #[test]
    fn plugin_loads() {
        assert_eq!(ProtoPlugin.id(), "proto");
        assert!(ProtoPlugin.extensions().contains(&".proto"));
    }

    #[test]
    fn extracts_package_qualified_defs() {
        let f = extract(SVC);
        let qns: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(qns.contains(&"foo.bar.GetReq"));
        assert!(qns.contains(&"foo.bar.Svc"));
        assert!(qns.contains(&"foo.bar.Color"), "enum def, got {qns:?}");
    }

    #[test]
    fn message_field_and_rpc_references() {
        let f = extract(SVC);
        let refs: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(refs.contains(&"Nested"), "field type ref, got {refs:?}");
        assert!(refs.contains(&"Item"), "repeated field + rpc return ref");
        assert!(refs.contains(&"GetReq"), "rpc request ref");
        // scalar field types must not appear
        assert!(!refs.contains(&"string"));
        assert!(!refs.contains(&"int32"));
    }
}
