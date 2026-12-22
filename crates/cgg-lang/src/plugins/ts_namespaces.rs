//! TypeScript `namespace` blocks: the names each scope of a file declares,
//! for `cgg_resolve::ts_namespaces` to resolve qualified and bare calls
//! against.

use cgg_core::{TsMemberKind, TsScope, TsScopeMember};
use tree_sitter::Node;

fn text<'s>(n: Node, source: &'s [u8]) -> &'s str {
    n.utf8_text(source).unwrap_or("")
}

/// A dotted path without the whitespace it may be written with.
fn path_of(n: Node, source: &[u8]) -> String {
    text(n, source)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// The path a `namespace`/`module` declaration writes (`A.B`); `None` for
/// `declare module 'lib'`, whose name is a module specifier.
pub(crate) fn written_path(decl: Node, source: &[u8]) -> Option<String> {
    let name = decl.child_by_field_name("name")?;
    if !matches!(name.kind(), "identifier" | "nested_identifier") {
        return None;
    }
    Some(path_of(name, source)).filter(|p| !p.is_empty())
}

/// The file's own scope, then one per namespace block, outermost first.
/// Blocks inside a `declare module 'lib'` belong to that module and are
/// left out.
pub(crate) fn scopes(root: Node, source: &[u8]) -> Vec<TsScope> {
    let mut c = root.walk();
    let module = root.named_children(&mut c).any(|s| match s.kind() {
        "export_statement" => true,
        // `import P = A.B;` alone does not make a file a module.
        "import_statement" => true,
        _ => false,
    });
    let mut out = Vec::new();
    collect(root, "", !module, false, source, &mut out);
    out
}

/// Records the scope `body` is, then the namespaces inside it.
fn collect(
    body: Node,
    path: &str,
    global: bool,
    ambient: bool,
    source: &[u8],
    out: &mut Vec<TsScope>,
) {
    let at = out.len();
    out.push(TsScope {
        path: path.to_string(),
        start_byte: body.start_byte() as u32,
        end_byte: body.end_byte() as u32,
        global,
        ambient,
        members: Vec::new(),
    });
    let mut members = Vec::new();
    let mut c = body.walk();
    for stmt in body.named_children(&mut c) {
        member(
            stmt,
            path,
            global,
            ambient,
            ambient,
            source,
            &mut members,
            out,
        );
    }
    out[at].members = members;
}

#[allow(clippy::too_many_arguments)]
fn member(
    n: Node,
    path: &str,
    global: bool,
    ambient: bool,
    exported: bool,
    source: &[u8],
    members: &mut Vec<TsScopeMember>,
    out: &mut Vec<TsScope>,
) {
    let mut add = |name: &str, kind: TsMemberKind| {
        if !name.is_empty() {
            members.push(TsScopeMember {
                name: name.to_string(),
                exported,
                kind,
            });
        }
    };
    let name = || {
        n.child_by_field_name("name")
            .map_or("", |x| text(x, source))
    };
    match n.kind() {
        "function_declaration"
        | "generator_function_declaration"
        | "function_signature" => add(name(), TsMemberKind::Function),
        "class_declaration" | "abstract_class_declaration" => {
            add(name(), TsMemberKind::Class)
        }
        "enum_declaration" => add(name(), TsMemberKind::Value),
        "lexical_declaration" | "variable_declaration" => {
            let mut c = n.walk();
            for d in n.named_children(&mut c) {
                let Some(target) = d.child_by_field_name("name") else {
                    continue;
                };
                // A destructuring pattern binds each name in it.
                let mut stack = vec![target];
                while let Some(t) = stack.pop() {
                    if matches!(
                        t.kind(),
                        "identifier" | "shorthand_property_identifier_pattern"
                    ) {
                        add(text(t, source), TsMemberKind::Value);
                    } else {
                        let mut k = t.walk();
                        stack.extend(t.named_children(&mut k));
                    }
                }
            }
        }
        "import_alias" => {
            let mut c = n.walk();
            let parts: Vec<Node> = n.named_children(&mut c).collect();
            if let [alias, target] = parts.as_slice() {
                add(
                    text(*alias, source),
                    TsMemberKind::Alias(path_of(*target, source)),
                );
            }
        }
        "internal_module" | "module" => {
            let Some(written) = written_path(n, source) else {
                return;
            };
            let segs: Vec<&str> = written.split('.').collect();
            add(segs[0], TsMemberKind::Namespace);
            // `declare module A;` has no body and declares nothing.
            let Some(body) = n.child_by_field_name("body") else {
                return;
            };
            let mut full = path.to_string();
            for (i, seg) in segs.iter().enumerate() {
                if !full.is_empty() {
                    full.push('.');
                }
                full.push_str(seg);
                // `namespace A.B {}` exports `B` from `A`.
                if let Some(next) = segs.get(i + 1) {
                    out.push(TsScope {
                        path: full.clone(),
                        start_byte: body.start_byte() as u32,
                        end_byte: body.end_byte() as u32,
                        global,
                        ambient,
                        members: vec![TsScopeMember {
                            name: next.to_string(),
                            exported: true,
                            kind: TsMemberKind::Namespace,
                        }],
                    });
                }
            }
            collect(body, &full, global, ambient, source, out);
        }
        // A `namespace` statement parses as an expression statement.
        "expression_statement" => {
            if let Some(inner) = n
                .named_child(0)
                .filter(|x| matches!(x.kind(), "internal_module" | "module"))
            {
                member(inner, path, global, ambient, exported, source, members, out);
            }
        }
        "export_statement" => {
            let mut c = n.walk();
            for x in n.named_children(&mut c) {
                member(x, path, global, ambient, true, source, members, out);
            }
        }
        "ambient_declaration" => {
            let mut c = n.walk();
            for x in n.named_children(&mut c) {
                if x.kind() == "statement_block" {
                    // `declare global { … }`: its namespaces are every
                    // file's, wherever they are written.
                    let mut k = x.walk();
                    let mut names = Vec::new();
                    for s in x.named_children(&mut k) {
                        member(s, "", true, true, true, source, &mut names, out);
                    }
                } else {
                    // Everything an ambient namespace declares is exported.
                    member(x, path, global, true, exported, source, members, out);
                }
            }
        }
        _ => {}
    }
}
