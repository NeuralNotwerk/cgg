//! TypeScript `namespace` blocks: the names each scope of a file declares,
//! for `cgg_resolve::ts_namespaces` to resolve qualified and bare calls
//! against.

use cgg_core::{TsHiding, TsMemberKind, TsScope, TsScopeMember};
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

/// Every value bound inside a function or a block, with the span it is in
/// scope in. What the file or a namespace declares directly is not here.
pub(crate) fn hiding(root: Node, source: &[u8]) -> Vec<TsHiding> {
    let mut h = Hiding {
        source,
        out: Vec::new(),
    };
    h.walk(root, None, None);
    h.out
}

type Span = (u32, u32);

fn span(n: Node) -> Span {
    (n.start_byte() as u32, n.end_byte() as u32)
}

struct Hiding<'s> {
    source: &'s [u8],
    out: Vec<TsHiding>,
}

impl Hiding<'_> {
    fn add(&mut self, name: Node, (start_byte, end_byte): Span, names_type: bool) {
        let name = text(name, self.source);
        if !name.is_empty() {
            self.out.push(TsHiding {
                name: name.to_string(),
                start_byte,
                end_byte,
                names_type,
            });
        }
    }

    /// Adds each name a pattern binds, over each of `spans`.
    fn pattern(&mut self, p: Node, spans: &[Span]) {
        match p.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                for &s in spans {
                    self.add(p, s, false);
                }
            }
            "pair_pattern" => {
                if let Some(v) = p.child_by_field_name("value") {
                    self.pattern(v, spans);
                }
            }
            "assignment_pattern" | "object_assignment_pattern" => {
                if let Some(l) = p.child_by_field_name("left") {
                    self.pattern(l, spans);
                }
            }
            "required_parameter" | "optional_parameter" => {
                if let Some(x) = p.child_by_field_name("pattern") {
                    self.pattern(x, spans);
                }
            }
            "object_pattern" | "array_pattern" | "rest_pattern" => {
                let mut c = p.walk();
                for x in p.named_children(&mut c) {
                    self.pattern(x, spans);
                }
            }
            _ => {}
        }
    }

    /// A function's parameters: in scope in the list and the body, not in
    /// the decorators written on them, which the class around evaluates.
    fn parameters(&mut self, f: Node) {
        let end = f.end_byte() as u32;
        if let Some(p) = f.child_by_field_name("parameter") {
            self.pattern(p, &[(p.start_byte() as u32, end)]);
        }
        let Some(list) = f.child_by_field_name("parameters") else {
            return;
        };
        let mut from = list.start_byte() as u32;
        let mut spans = Vec::new();
        let mut c = list.walk();
        let params: Vec<Node> = list.named_children(&mut c).collect();
        for p in &params {
            let mut k = p.walk();
            for d in p.named_children(&mut k) {
                if d.kind() == "decorator" {
                    spans.push((from, d.start_byte() as u32));
                    from = d.end_byte() as u32;
                }
            }
        }
        spans.push((from, end));
        for p in params {
            self.pattern(p, &spans);
        }
    }

    /// A function or class expression's own name, in scope inside it. One
    /// bound to the same name (`f = function f() {}`) is that binding.
    fn own_name(&mut self, n: Node, names_type: bool) {
        let Some(name) = n.child_by_field_name("name") else {
            return;
        };
        let bound = n
            .parent()
            .filter(|p| p.kind() == "variable_declarator")
            .and_then(|p| p.child_by_field_name("name"))
            .is_some_and(|b| text(b, self.source) == text(name, self.source));
        if !bound {
            self.add(name, span(n), names_type);
        }
    }

    /// `function`: the span of the function around; `block`: of the block.
    /// `None` at the level of the file or a namespace, whose declarations
    /// are members.
    fn walk(&mut self, n: Node, function: Option<Span>, block: Option<Span>) {
        let (mut function, mut block) = (function, block);
        match n.kind() {
            "internal_module" | "module" => {
                // Its body is a `statement_block` that declares members.
                if let Some(body) = n.child_by_field_name("body") {
                    self.children(body, None, None);
                }
                return;
            }
            "function_declaration" | "generator_function_declaration" => {
                if let (Some(b), Some(name)) = (block, n.child_by_field_name("name")) {
                    self.add(name, b, false);
                }
                self.parameters(n);
                (function, block) = (Some(span(n)), Some(span(n)));
            }
            "function_expression" | "generator_function" | "function" => {
                self.own_name(n, false);
                self.parameters(n);
                (function, block) = (Some(span(n)), Some(span(n)));
            }
            "arrow_function" | "method_definition" => {
                self.parameters(n);
                (function, block) = (Some(span(n)), Some(span(n)));
            }
            "class_declaration" | "abstract_class_declaration" | "enum_declaration" => {
                if let (Some(b), Some(name)) = (block, n.child_by_field_name("name")) {
                    self.add(name, b, true);
                }
            }
            "class" => self.own_name(n, true),
            "class_static_block" => {
                (function, block) = (Some(span(n)), Some(span(n)));
            }
            "statement_block" | "switch_body" | "for_statement" => block = Some(span(n)),
            "for_in_statement" => {
                block = Some(span(n));
                if let (Some(kind), Some(left)) =
                    (n.child_by_field_name("kind"), n.child_by_field_name("left"))
                {
                    let var = kind.kind() == "var";
                    let at = if var { function } else { block };
                    self.pattern(left, at.as_slice());
                }
            }
            "catch_clause" => {
                if let Some(p) = n.child_by_field_name("parameter") {
                    self.pattern(p, &[span(n)]);
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                let at = if n.kind() == "variable_declaration" {
                    function
                } else {
                    block
                };
                let mut c = n.walk();
                for d in n.named_children(&mut c) {
                    // `const { A } = require('./a')` binds the module's
                    // own: an import record says so.
                    let value = d.child_by_field_name("value");
                    let Some(name) = d
                        .child_by_field_name("name")
                        .filter(|_| !value.is_some_and(|v| self.loads_module(v)))
                    else {
                        continue;
                    };
                    // `const C = class { … }` names a class.
                    if name.kind() == "identifier"
                        && value.is_some_and(|v| v.kind() == "class")
                    {
                        for &s in at.as_slice() {
                            self.add(name, s, true);
                        }
                    } else {
                        self.pattern(name, at.as_slice());
                    }
                }
            }
            _ => {}
        }
        self.children(n, function, block);
    }

    fn loads_module(&self, v: Node) -> bool {
        let mut v = v;
        // `await import('m')`, `require('m').A`, `(await import('m')).A`.
        while let Some(inner) = match v.kind() {
            "await_expression" | "parenthesized_expression" => v.named_child(0),
            "member_expression" => v.child_by_field_name("object"),
            _ => None,
        } {
            v = inner;
        }
        v.kind() == "call_expression"
            && v.child_by_field_name("function")
                .is_some_and(|f| matches!(text(f, self.source), "require" | "import"))
    }

    fn children(&mut self, n: Node, function: Option<Span>, block: Option<Span>) {
        let mut c = n.walk();
        for x in n.named_children(&mut c) {
            if x.named_child_count() > 0 {
                self.walk(x, function, block);
            }
        }
    }
}
