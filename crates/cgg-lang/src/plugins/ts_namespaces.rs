//! TypeScript `namespace` blocks: the names each scope of a file declares,
//! for `cgg_resolve::ts_namespaces` to resolve qualified and bare calls
//! against.

use std::collections::HashSet;

use cgg_core::{
    FileFacts, JsRead, JsWrite, TsHiding, TsMemberKind, TsScope, TsScopeMember,
};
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
///
/// The names bound to a member of what the module names go to
/// [`FileFacts::js_reads`] from the same walk, and what the file writes
/// again to [`FileFacts::js_writes`].
pub(crate) fn hiding(
    root: Node,
    source: &[u8],
    grammar: &crate::Grammar,
    facts: &mut FileFacts,
) {
    let heads = module_heads(facts);
    let own: HashSet<&str> = own_heads(facts)
        .map(|p| p.split('.').next().unwrap_or(p))
        .collect();
    let mut h = Hiding {
        source,
        grammar,
        out: Vec::new(),
        heads: &heads,
        own: &own,
        reads: Vec::new(),
        writes: Vec::new(),
        assigned: HashSet::new(),
        vars: HashSet::new(),
        in_namespace: false,
    };
    h.walk(root, None, None);
    let (out, mut reads, writes, assigned) = (h.out, h.reads, h.writes, h.assigned);
    reads.retain(|r| !assigned.contains(r.name.as_str()));
    let writes = writes
        .into_iter()
        .filter(|(path, ..)| path.contains('.') || assigned.contains(path))
        .map(|(path, site_byte, value)| JsWrite {
            path: path.split_whitespace().collect(),
            site_byte,
            value: value.to_string(),
        })
        .collect();
    facts.ts_hiding = out;
    facts.js_reads = reads;
    facts.js_writes = writes;
}

/// The names whose members the resolver can look up: the file's object
/// literals, its namespaces and what it imports.
fn module_heads(facts: &FileFacts) -> HashSet<String> {
    let first = |p: &str| p.split('.').next().unwrap_or(p).to_string();
    let mut heads: HashSet<String> = own_heads(facts).map(first).collect();
    // `const make = Factory.make`.
    let statics = facts.definitions.iter();
    let statics = statics.filter(|d| d.variant == cgg_core::DefVariant::StaticMethod);
    heads.extend(statics.map(|d| first(&d.qualified_name)));
    for i in &facts.imports {
        if matches!(i.kind.as_str(), "import" | "from-import") {
            heads.extend(i.alias.split(',').map(|item| {
                let item = item.trim();
                item.rsplit_once(" as ")
                    .map_or(item, |(_, l)| l.trim())
                    .to_string()
            }));
        }
    }
    heads.retain(|h| !h.is_empty() && h != "default");
    heads
}

/// The paths of the file's object literals and namespaces.
fn own_heads(facts: &FileFacts) -> impl Iterator<Item = &str> {
    let objects = facts.js_objects.iter().map(|o| o.path.as_str());
    let scopes = facts.ts_scopes.iter().map(|s| s.path.as_str());
    objects.chain(scopes).filter(|p| !p.is_empty())
}

/// Keeps the value reads of the file's own objects and namespaces.
pub(crate) fn keep_own_value_reads(facts: &mut FileFacts) {
    if facts.js_value_reads.is_empty() {
        return;
    }
    let reads = std::mem::take(&mut facts.js_value_reads);
    let own: HashSet<&str> = own_heads(facts)
        .map(|p| p.split('.').next().unwrap_or(p))
        .collect();
    let kept = reads
        .into_iter()
        .filter(|r| own.contains(r.receiver_hint.split('.').next().unwrap_or("")))
        .collect();
    facts.js_value_reads = kept;
}

type Span = (u32, u32);

/// A value written in more bytes than this is not compared with another.
const MAX_WRITTEN_VALUE: usize = 80;

fn span(n: Node) -> Span {
    (n.start_byte() as u32, n.end_byte() as u32)
}

struct Hiding<'s> {
    source: &'s [u8],
    grammar: &'s crate::Grammar,
    out: Vec<TsHiding>,
    heads: &'s HashSet<String>,
    /// The heads that are the file's own objects and namespaces.
    own: &'s HashSet<&'s str>,
    reads: Vec<JsRead>,
    /// Path, place and value of each write ([`JsWrite`]).
    writes: Vec<(&'s str, u32, &'s str)>,
    /// The names an assignment writes, or a second `var` of the scope.
    assigned: HashSet<&'s str>,
    vars: HashSet<(&'s str, Option<Span>)>,
    in_namespace: bool,
}

impl<'s> Hiding<'s> {
    /// The path a value reads: names, or a `require('…')` and names.
    fn read_path(&self, v: Node) -> Option<Vec<String>> {
        match self.grammar.kind(v) {
            "identifier" => {
                let head = text(v, self.source);
                self.heads.contains(head).then(|| vec![head.to_string()])
            }
            "call_expression" => self
                .loads_module(v)
                .then(|| text(v, self.source))
                .filter(|t| t.starts_with("require"))
                .map(|t| vec![t.to_string()]),
            "member_expression" => {
                let mut path = self.read_path(self.grammar.field(v, "object")?)?;
                let key = self
                    .grammar
                    .field(v, "property")
                    .filter(|k| self.grammar.kind(*k) == "property_identifier")?;
                path.push(text(key, self.source).to_string());
                Some(path)
            }
            _ => None,
        }
    }

    /// Records the names a declarator binds to members of `value`.
    fn read(&mut self, d: Node, scope: Option<Span>) {
        let (Some(name), Some(value)) = (
            self.grammar.field(d, "name"),
            self.grammar.field(d, "value"),
        ) else {
            return;
        };
        if !matches!(self.grammar.kind(name), "identifier" | "object_pattern")
            || scope.is_none() && self.in_namespace
        {
            return;
        }
        let Some(path) = self.read_path(super::js_objects::unwrap(value)) else {
            return;
        };
        if path.len() == 1
            && (self.grammar.kind(name) == "identifier" || path[0].contains('('))
        {
            // A copy of a name; what a `require` binds is an import.
            return;
        }
        self.read_pattern(name, path, d.start_byte() as u32, scope, 0);
    }

    fn read_pattern(
        &mut self,
        p: Node,
        path: Vec<String>,
        site_byte: u32,
        scope: Option<Span>,
        depth: u8,
    ) {
        match self.grammar.kind(p) {
            "identifier" | "shorthand_property_identifier_pattern" => {
                self.reads.push(JsRead {
                    name: text(p, self.source).to_string(),
                    path,
                    site_byte,
                    scope,
                });
            }
            "object_pattern" if depth < 6 => {
                let mut c = p.walk();
                for x in p.named_children(&mut c) {
                    // `{ a = b }` may be `b`: not read.
                    let (key, to) = match self.grammar.kind(x) {
                        "shorthand_property_identifier_pattern" => (Some(x), Some(x)),
                        "pair_pattern" => (
                            self.grammar.field(x, "key").filter(|k| {
                                self.grammar.kind(*k) == "property_identifier"
                            }),
                            self.grammar.field(x, "value"),
                        ),
                        _ => (None, None),
                    };
                    if let (Some(key), Some(to)) = (key, to) {
                        let mut path = path.clone();
                        path.push(text(key, self.source).to_string());
                        self.read_pattern(to, path, site_byte, scope, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }

    /// Records the write of `value` to `path`; one that only clears it
    /// (`f = null`) puts nothing else there.
    fn write(&mut self, path: &'s str, at: Node, value: Option<Node>) {
        let value = value.map(super::js_objects::unwrap);
        if value.is_some_and(|v| {
            matches!(self.grammar.kind(v), "null" | "undefined" | "false")
                || text(v, self.source) == "void 0"
        }) {
            return;
        }
        let value = value
            .filter(|v| {
                matches!(
                    self.grammar.kind(*v),
                    "identifier" | "member_expression" | "call_expression"
                ) && v.byte_range().len() <= MAX_WRITTEN_VALUE
            })
            .map_or("", |v| text(v, self.source));
        self.writes.push((path, at.start_byte() as u32, value));
    }

    /// An assignment to a name, or to a member of what the file imports. Its
    /// own objects' members are `js_objects`' to doubt.
    fn assignment(&mut self, left: Node, value: Option<Node>) {
        match self.grammar.kind(left) {
            "identifier" => {
                self.write(text(left, self.source), left, value);
            }
            "member_expression" => {
                if let Some(p) = super::js_objects::path_of(left, self.source)
                    && self.heads.contains(p[0])
                    && !self.own.contains(p[0])
                {
                    self.write(text(left, self.source), left, value);
                }
            }
            _ => {}
        }
    }

    /// Adds each name an assignment's left side writes.
    fn written(&mut self, left: Node) {
        match self.grammar.kind(left) {
            "identifier" | "shorthand_property_identifier_pattern" => {
                self.assigned.insert(text(left, self.source));
            }
            "object_pattern"
            | "array_pattern"
            | "pair_pattern"
            | "rest_pattern"
            | "assignment_pattern"
            | "object_assignment_pattern"
            | "parenthesized_expression" => {
                let mut c = left.walk();
                for x in left.named_children(&mut c) {
                    self.written(x);
                }
            }
            _ => {}
        }
    }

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
        match self.grammar.kind(p) {
            "identifier" | "shorthand_property_identifier_pattern" => {
                for &s in spans {
                    self.add(p, s, false);
                }
            }
            "pair_pattern" => {
                if let Some(v) = self.grammar.field(p, "value") {
                    self.pattern(v, spans);
                }
            }
            "assignment_pattern" | "object_assignment_pattern" => {
                if let Some(l) = self.grammar.field(p, "left") {
                    self.pattern(l, spans);
                }
            }
            "required_parameter" | "optional_parameter" => {
                if let Some(x) = self.grammar.field(p, "pattern") {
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
        if let Some(p) = self.grammar.field(f, "parameter") {
            self.pattern(p, &[(p.start_byte() as u32, end)]);
        }
        let Some(list) = self.grammar.field(f, "parameters") else {
            return;
        };
        let mut from = list.start_byte() as u32;
        let mut spans = Vec::new();
        let mut c = list.walk();
        let params: Vec<Node> = list.named_children(&mut c).collect();
        for p in &params {
            let mut k = p.walk();
            for d in p.named_children(&mut k) {
                if self.grammar.kind(d) == "decorator" {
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
        let Some(name) = self.grammar.field(n, "name") else {
            return;
        };
        let bound = n
            .parent()
            .filter(|p| self.grammar.kind(*p) == "variable_declarator")
            .and_then(|p| self.grammar.field(p, "name"))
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
        match self.grammar.kind(n) {
            "internal_module" | "module" => {
                // Its body is a `statement_block` that declares members.
                if let Some(body) = self.grammar.field(n, "body") {
                    let outer = std::mem::replace(&mut self.in_namespace, true);
                    self.children(body, None, None);
                    self.in_namespace = outer;
                }
                return;
            }
            "function_declaration" | "generator_function_declaration" => {
                if let Some(name) = self.grammar.field(n, "name") {
                    if let Some(b) = block {
                        self.add(name, b, false);
                    }
                    self.write(text(name, self.source), n, None);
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
                if let (Some(b), Some(name)) = (block, self.grammar.field(n, "name")) {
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
                    (self.grammar.field(n, "kind"), self.grammar.field(n, "left"))
                {
                    let var = self.grammar.kind(kind) == "var";
                    let at = if var { function } else { block };
                    self.pattern(left, at.as_slice());
                }
            }
            "catch_clause" => {
                if let Some(p) = self.grammar.field(n, "parameter") {
                    self.pattern(p, &[span(n)]);
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                let at = if self.grammar.kind(n) == "variable_declaration" {
                    function
                } else {
                    block
                };
                let mut c = n.walk();
                for d in n.named_children(&mut c) {
                    if let (Some(name), Some(v)) = (
                        self.grammar.field(d, "name"),
                        self.grammar.field(d, "value"),
                    ) && self.grammar.kind(name) == "identifier"
                    {
                        self.write(text(name, self.source), d, Some(v));
                    }
                    // `const { A } = require('./a')` binds the module's
                    // own: an import record says so.
                    let value = self.grammar.field(d, "value");
                    let Some(name) = self.grammar.field(d, "name") else {
                        continue;
                    };
                    if let Some(v) = value.filter(|v| self.loads_module(*v)) {
                        // `const { users } = require('./a').api` is that
                        // member; `const { A } = …` may be a class.
                        if self.grammar.kind(v) == "member_expression" {
                            if !self.binds_capital(name) {
                                self.pattern(name, at.as_slice());
                            }
                            self.read(d, at);
                        }
                        continue;
                    }
                    // `const C = class { … }` names a class.
                    if self.grammar.kind(name) == "identifier"
                        && value.is_some_and(|v| self.grammar.kind(v) == "class")
                    {
                        for &s in at.as_slice() {
                            self.add(name, s, true);
                        }
                    } else {
                        self.pattern(name, at.as_slice());
                        self.read(d, at);
                    }
                    if self.grammar.kind(n) == "variable_declaration"
                        && let Some(name) = self
                            .grammar
                            .field(d, "name")
                            .filter(|n| self.grammar.kind(*n) == "identifier")
                            .map(|n| text(n, self.source))
                        && !self.vars.insert((name, at))
                    {
                        self.assigned.insert(name);
                    }
                }
            }
            "assignment_expression" | "augmented_assignment_expression" => {
                if let Some(l) = self.grammar.field(n, "left") {
                    self.written(l);
                    self.assignment(l, self.grammar.field(n, "right"));
                }
            }
            _ => {}
        }
        self.children(n, function, block);
    }

    /// Whether a name written in the declared `pattern` starts with a
    /// capital.
    fn binds_capital(&self, pattern: Node) -> bool {
        text(pattern, self.source)
            .split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$')))
            .any(|w| w.starts_with(char::is_uppercase))
    }

    fn loads_module(&self, v: Node) -> bool {
        let mut v = v;
        // `await import('m')`, `require('m').A`, `(await import('m')).A`.
        while let Some(inner) = match self.grammar.kind(v) {
            "await_expression" | "parenthesized_expression" => v.named_child(0),
            "member_expression" => self.grammar.field(v, "object"),
            _ => None,
        } {
            v = inner;
        }
        self.grammar.kind(v) == "call_expression"
            && self
                .grammar
                .field(v, "function")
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
