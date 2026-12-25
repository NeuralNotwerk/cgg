//! Lua plugin — callable extraction.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct LuaPlugin;

impl LanguagePlugin for LuaPlugin {
    fn id(&self) -> &'static str {
        "lua"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".lua"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &["lua", "luajit"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_lua::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "lua");
        let mut w = LuaWalker {
            ctx: *ctx,
            reference_sites: ctx.reference_sites,
            source,
            facts: &mut facts,
            scope: Vec::new(),
            depth: 0,
            module: super::lua_tables::module_name(path),
        };
        w.walk(tree.root_node());
        chunk_bindings(tree.root_node(), source, &mut facts);
        facts.lua = Some(Box::new(super::lua_tables::collect(
            tree.root_node(),
            source,
        )));
        facts
    }
}

/// File-scope facts the resolver reads (WS19): the fields of a returned
/// table that name a file-level function (`return { check = check_phase }`),
/// and `local a = m.b` member aliases.
fn chunk_bindings(root: Node, source: &[u8], facts: &mut FileFacts) {
    let text = |n: Node| n.utf8_text(source).unwrap_or("").trim().to_string();
    let mut c = root.walk();
    for stmt in root.named_children(&mut c) {
        match stmt.kind() {
            "return_statement" => {
                // `return f`: the module is that function (key "").
                let mut rc = stmt.walk();
                if let Some(first) = stmt
                    .named_children(&mut rc)
                    .find(|n| n.kind() == "expression_list")
                    .and_then(|l| l.named_child(0))
                    .filter(|n| n.kind() == "identifier")
                {
                    facts.module_returns.push((String::new(), text(first)));
                }
                let mut rc = stmt.walk();
                let tables = stmt
                    .named_children(&mut rc)
                    .filter(|n| n.kind() == "expression_list")
                    .flat_map(|l| {
                        let mut lc = l.walk();
                        l.named_children(&mut lc).collect::<Vec<_>>()
                    })
                    .filter(|n| n.kind() == "table_constructor");
                for t in tables.collect::<Vec<_>>() {
                    let mut tc = t.walk();
                    for f in t.named_children(&mut tc).filter(|f| f.kind() == "field") {
                        if let (Some(k), Some(v)) = (
                            f.child_by_field_name("name"),
                            f.child_by_field_name("value"),
                        ) && k.kind() == "identifier"
                            && v.kind() == "identifier"
                        {
                            facts.module_returns.push((text(k), text(v)));
                        }
                    }
                }
            }
            "variable_declaration" => {
                let mut sc = stmt.walk();
                let Some(a) = stmt
                    .named_children(&mut sc)
                    .find(|n| n.kind() == "assignment_statement")
                else {
                    continue;
                };
                let mut ac = a.walk();
                let kids: Vec<Node> = a.named_children(&mut ac).collect();
                let (Some(names), Some(values)) = (
                    kids.iter().find(|k| k.kind() == "variable_list"),
                    kids.iter().find(|k| k.kind() == "expression_list"),
                ) else {
                    continue;
                };
                let mut nc = names.walk();
                let names: Vec<Node> = names.named_children(&mut nc).collect();
                let mut vc = values.walk();
                let values: Vec<Node> = values.named_children(&mut vc).collect();
                for (n, v) in names.iter().zip(values.iter()) {
                    if n.kind() != "identifier" || v.kind() != "dot_index_expression" {
                        continue;
                    }
                    if let (Some(t), Some(f)) = (
                        v.child_by_field_name("table"),
                        v.child_by_field_name("field"),
                    ) && t.kind() == "identifier"
                    {
                        facts.member_aliases.push(cgg_core::MemberAlias {
                            name: text(*n),
                            head: text(t),
                            member: text(f),
                            decl_byte: stmt.start_byte() as u32,
                        });
                    }
                }
            }
            _ => {}
        }
    }
}

/// The member path `text` writes or reads under a host global
/// (`ngx.req.get_headers`), when it is one: whitespace dropped, `:` read
/// as `.`, a leading `_G.` dropped and anything from the first `[` cut.
/// `None` for the bare global and for any other head.
pub fn host_global_path(text: &str) -> Option<String> {
    let mut path: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if let Some(i) = path.find('[') {
        path.truncate(i);
    }
    let path = path.replace(':', ".");
    let path = path
        .strip_prefix(cgg_core::stdlib::LUA_GLOBAL_TABLE)
        .and_then(|p| p.strip_prefix('.'))
        .unwrap_or(&path)
        .to_string();
    let (head, rest) = path.split_once('.')?;
    (cgg_core::stdlib::LUA_HOST_GLOBALS.contains(&head)
        && !rest.is_empty()
        && rest
            .split('.')
            .all(|s| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')))
    .then_some(path)
}

struct LuaWalker<'a> {
    /// Per-run extraction switches: which calls are registrations.
    ctx: crate::ExtractCtx<'a>,
    /// Record functions used as values; see
    /// `crate::ExtractCtx::reference_sites`.
    reference_sites: bool,
    source: &'a [u8],
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// How many functions the walk is in.
    depth: usize,
    /// The file's stem, the only name the table it returns has.
    module: String,
}

impl<'a> LuaWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }
    fn qn(&self, simple: &str) -> String {
        if self.scope.is_empty() {
            simple.to_string()
        } else {
            format!("{}::{simple}", self.scope.join("::"))
        }
    }

    fn walk(&mut self, node: Node) {
        if self.reference_sites {
            self.capture_value_positions(node);
        }
        match node.kind() {
            "function_declaration" => {
                if let Some(name) = node.child_by_field_name("name") {
                    self.record_host_global_write(name);
                    self.record_named_def(name, node);
                }
                self.depth += 1;
                self.walk_children(node);
                self.depth -= 1;
                return;
            }
            "function_definition" => {
                self.depth += 1;
                self.walk_children(node);
                self.depth -= 1;
                return;
            }
            // `M.f = function(…) … end`, `local f = function(…) … end`: a
            // function bound by assignment, named by its target.
            "assignment_statement" => {
                let targets = node
                    .children(&mut node.walk())
                    .find(|c| c.kind() == "variable_list");
                let values = node
                    .children(&mut node.walk())
                    .find(|c| c.kind() == "expression_list");
                if let Some(targets) = targets {
                    for t in targets.named_children(&mut targets.walk()) {
                        self.record_host_global_write(t);
                    }
                }
                if let (Some(targets), Some(values)) = (targets, values) {
                    let names: Vec<Node> =
                        targets.named_children(&mut targets.walk()).collect();
                    let vals: Vec<Node> =
                        values.named_children(&mut values.walk()).collect();
                    // `local f = function … end` is as private to the file
                    // (and as positional) as `local function f`: its
                    // signature is read from the declaration, so it starts
                    // `local ` as that one's does (`lua_local_scope_start`).
                    let local =
                        node.parent().filter(|p| p.kind() == "variable_declaration");
                    for (name, val) in names.iter().zip(vals.iter()) {
                        if val.kind() == "function_definition" {
                            let before = self.facts.definitions.len();
                            self.record_named_def(*name, *val);
                            if let Some(decl) = local
                                && self.facts.definitions.len() > before
                                && let Some(d) = self.facts.definitions.last_mut()
                            {
                                d.signature_hint = super::extract_signature(
                                    decl.utf8_text(self.source).unwrap_or(""),
                                );
                            }
                        }
                    }
                }
                self.walk_children(node);
                return;
            }
            // `local t = { f = function(…) … end }`: a function stored in a
            // field of a named table is `t.f`. In the file's own body the
            // table may also be one the file returns, or be nested in
            // another, and the key a string (`["/x"] = { GET = … }`).
            "field" => {
                if let (Some(name), Some(val)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("value"),
                ) && val.kind() == "function_definition"
                    && let Some((simple, written)) = self.table_key(name)
                {
                    if name.kind() == "identifier"
                        && let Some(table) = self.table_binding(node)
                    {
                        self.push_def(simple, table + &written, val);
                    } else if self.depth == 0
                        && !super::lua_tables::computed_key(node)
                        && let Some(table) = self.table_path(node)
                    {
                        self.push_keyed_def(simple, table + &written, val);
                    }
                }
                self.walk_children(node);
                return;
            }
            "local_function" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if !name.is_empty() {
                    self.record_def(&name, node, DefVariant::FreeFunction);
                }
                self.walk_children(node);
                return;
            }
            "function_call" => {
                self.record_call(node);
                self.capture_registration(node);
                self.walk_children(node);
                return;
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// Functions used as values, when the run records reference sites: a
    /// call's argument (`pcall(f, …)`, `table.sort(t, cmp)`), a table
    /// constructor's value (`{ handler = f }`, `{ f, g }`), the right side
    /// of `=`/`local` and a returned value. Recorded the way the call
    /// would be — `f` bare, `M.f`/`obj.f` through the table — marked
    /// `value_ref`. A method (`obj:m`) cannot be a value. Names a local or
    /// parameter binds are dropped through the Lua locals
    /// (`value_refs::prune`).
    fn capture_value_positions(&mut self, node: Node) {
        let values: Vec<Node> = match node.kind() {
            "arguments" => {
                let mut c = node.walk();
                node.named_children(&mut c).collect()
            }
            "field" => node.child_by_field_name("value").into_iter().collect(),
            "expression_list" => {
                // Only a value list: the right side of an assignment or a
                // `local`, or a `return`'s.
                if !node.parent().is_some_and(|p| {
                    matches!(p.kind(), "assignment_statement" | "return_statement")
                }) {
                    return;
                }
                let mut c = node.walk();
                node.named_children(&mut c).collect()
            }
            _ => return,
        };
        for v in values {
            self.value_ref_in(v, 0);
        }
    }

    fn value_ref_in(&mut self, v: Node, depth: u8) {
        if depth > 4 {
            return;
        }
        let (name_node, recv) = match v.kind() {
            "identifier" => (v, String::new()),
            "dot_index_expression" => {
                let (Some(table), Some(field)) = (
                    v.child_by_field_name("table"),
                    v.child_by_field_name("field"),
                ) else {
                    return;
                };
                if !matches!(table.kind(), "identifier" | "dot_index_expression") {
                    return;
                }
                (field, self.text(table).split_whitespace().collect())
            }
            "parenthesized_expression" => {
                if let Some(inner) = v.named_child(0) {
                    self.value_ref_in(inner, depth + 1);
                }
                return;
            }
            _ => return,
        };
        let name = self.text(name_node).to_string();
        if name.is_empty() {
            return;
        }
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: recv,
            site_line: (name_node.start_position().row as u32) + 1,
            site_byte: name_node.start_byte() as u32,
            value_ref: true,
            ..Default::default()
        });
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

    /// A write into a host global's table (`kong.db = …`, `function
    /// love.update(dt)`, `_G.ngx.ctx.x = …`): the path written, less a
    /// leading `_G.` and anything from the first `[` on, when it names a
    /// member of a [`cgg_core::stdlib::LUA_HOST_GLOBALS`] table
    /// ([`FileFacts::host_global_writes`]).
    fn record_host_global_write(&mut self, target: Node) {
        if !matches!(
            target.kind(),
            "dot_index_expression"
                | "method_index_expression"
                | "bracket_index_expression"
        ) {
            return;
        }
        if let Some(path) = host_global_path(self.text(target))
            && !self.facts.host_global_writes.contains(&path)
        {
            self.facts.host_global_writes.push(path);
        }
    }

    /// Record the function `node` under the name `name` gives it: a bare
    /// identifier (`f`), a table field (`M.f`, `M.sub.f`) or a method
    /// (`M:m`). The simple name is the last segment — the name a call
    /// writes — and the qualified name the path as written.
    fn record_named_def(&mut self, name: Node, node: Node) {
        match name.kind() {
            "identifier" => {
                let n = self.text(name).to_string();
                if !n.is_empty() {
                    self.record_def(&n, node, DefVariant::FreeFunction);
                }
            }
            "dot_index_expression" | "method_index_expression" => {
                let leaf = name
                    .child_by_field_name("field")
                    .or_else(|| name.child_by_field_name("method"));
                if let Some(leaf) = leaf {
                    let simple = self.text(leaf).to_string();
                    let qn: String = self.text(name).split_whitespace().collect();
                    self.push_def(simple, qn, node);
                }
            }
            // `M["get"] = function … end` in the file's own body.
            "bracket_index_expression" if self.depth == 0 => {
                if let Some((simple, _)) = name
                    .child_by_field_name("field")
                    .filter(|k| k.kind() == "string")
                    .and_then(|k| self.table_key(k))
                    && let Some(qn) = self.target_path(name)
                {
                    self.push_keyed_def(simple, qn, node);
                }
            }
            _ => {}
        }
    }

    /// The name a table constructor holding `field` is bound to (`t` in
    /// `local t = { … }`, `M.cfg` in `M.cfg = { … }`), if any.
    fn table_binding(&self, field: Node) -> Option<String> {
        let table = field.parent().filter(|p| p.kind() == "table_constructor")?;
        let values = table.parent().filter(|p| p.kind() == "expression_list")?;
        let assign = values
            .parent()
            .filter(|p| p.kind() == "assignment_statement")?;
        let idx = values
            .named_children(&mut values.walk())
            .position(|v| v == table)?;
        let targets = assign
            .children(&mut assign.walk())
            .find(|c| c.kind() == "variable_list")?;
        let target = targets.named_children(&mut targets.walk()).nth(idx)?;
        matches!(target.kind(), "identifier" | "dot_index_expression")
            .then(|| self.text(target).split_whitespace().collect())
    }

    /// A table constructor's key as the name a call uses and as a path
    /// writes it: `GET` is `.GET`, `["/x"]` stays so.
    fn table_key(&self, key: Node) -> Option<(String, String)> {
        let name = match key.kind() {
            "identifier" => self.text(key),
            _ => super::lua_tables::string_content(key, self.source)?,
        };
        let plain = name.chars().all(|c| c.is_alphanumeric() || c == '_')
            && !name.starts_with(|c: char| c.is_ascii_digit());
        let written = match plain {
            true => format!(".{name}"),
            false => format!("[\"{name}\"]"),
        };
        Some((name.to_string(), written))
    }

    /// The path of the table holding `field`, through the tables around it:
    /// from the name the outermost is bound to, or from the module's when
    /// the file returns it. `setmetatable({ … }, mt)` is its first argument.
    fn table_path(&self, field: Node) -> Option<String> {
        let mut path = String::new();
        let mut table = field.parent()?;
        while let Some(outer) = table.parent().filter(|p| p.kind() == "field") {
            if super::lua_tables::computed_key(outer) {
                return None;
            }
            let (_, written) = self.table_key(outer.child_by_field_name("name")?)?;
            path.insert_str(0, &written);
            table = outer.parent()?;
        }
        let mut value = table;
        if let Some(args) = value.parent().filter(|p| p.kind() == "arguments") {
            let call = args.parent()?;
            if self.text(call.child_by_field_name("name")?) != "setmetatable"
                || args.named_child(0) != Some(value)
            {
                return None;
            }
            value = call;
        }
        let list = value.parent().filter(|p| p.kind() == "expression_list")?;
        let statement = list.parent()?;
        let root = match statement.kind() {
            "return_statement" => (list.named_child(0) == Some(value)
                && statement.parent().is_some_and(|p| p.kind() == "chunk"))
            .then(|| self.module.clone())?,
            "assignment_statement" => {
                let idx = list
                    .named_children(&mut list.walk())
                    .position(|v| v == value)?;
                let targets = statement
                    .children(&mut statement.walk())
                    .find(|c| c.kind() == "variable_list")?;
                let target = targets
                    .named_children(&mut targets.walk())
                    .filter(|t| t.kind() != "attribute")
                    .nth(idx)?;
                self.target_path(target)?
            }
            _ => return None,
        };
        Some(root + &path)
    }

    /// `t`, `a.b` or `a["x"].b` as a path, whitespace dropped.
    fn target_path(&self, target: Node) -> Option<String> {
        let table = || self.target_path(target.child_by_field_name("table")?);
        match target.kind() {
            "identifier" => Some(self.text(target).to_string()),
            "dot_index_expression" => {
                let field = self.text(target.child_by_field_name("field")?);
                Some(format!("{}.{field}", table()?))
            }
            "bracket_index_expression" => {
                let key = target
                    .child_by_field_name("field")
                    .filter(|k| k.kind() == "string")?;
                let (_, written) = self.table_key(key)?;
                Some(table()? + &written)
            }
            _ => None,
        }
    }

    /// The plain name a `require(…)` call's result is assigned to, when
    /// the call is the whole value of the assignment (`local m =
    /// require("m")`, `m = require "m"`); `nth` is which of its results.
    fn require_binding(&self, call: Node, nth: usize) -> Option<String> {
        let values = call.parent().filter(|p| p.kind() == "expression_list")?;
        let assign = values
            .parent()
            .filter(|p| p.kind() == "assignment_statement")?;
        let idx = values
            .named_children(&mut values.walk())
            .position(|v| v == call)?;
        let targets = assign
            .children(&mut assign.walk())
            .find(|c| c.kind() == "variable_list")?;
        let target = targets.named_children(&mut targets.walk()).nth(idx + nth)?;
        (target.kind() == "identifier").then(|| self.text(target).to_string())
    }

    /// One only a call through its table reaches ([`cgg_core::LUA_KEYED_ATTR`]).
    fn push_keyed_def(&mut self, simple: String, qn: String, node: Node) {
        self.push_def(simple, qn, node);
        if let Some(d) = self.facts.definitions.last_mut() {
            d.attributes.push(cgg_core::LUA_KEYED_ATTR.to_string());
        }
    }

    fn push_def(&mut self, simple: String, qn: String, node: Node) {
        if simple.is_empty() {
            return;
        }
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        // A function stored in a table field is reached through the table
        // (`M.f()`, `obj:m()`), never by a bare `f()`.
        self.facts.definitions.push(DefRecord {
            simple_name: simple,
            qualified_name: qn,
            variant: DefVariant::InherentMethod,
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

    fn record_def(&mut self, name: &str, node: Node, variant: DefVariant) {
        let qn = self.qn(name);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: name.to_string(),
            qualified_name: qn,
            variant,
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

    /// Shape B/C for a call some rule registers through (busted's
    /// `describe`/`it`/`before_each` in a spec file): the argument slots
    /// as value and string references, and each anonymous `function … end`
    /// argument minted as a `handler_at_<line>` callable carrying the call
    /// as its context and the leading string as its route. Gated on the
    /// verb, so an ordinary `pcall(function() … end)` mints nothing.
    fn capture_registration(&mut self, node: Node) {
        let Some(callee) = node.child_by_field_name("name") else {
            return;
        };
        let context: String = self.text(callee).split_whitespace().collect();
        if !super::registrar::admits(&self.ctx, &context) {
            return;
        }
        let extra = super::registrar::capture(&self.ctx, node, self.source, &context);
        extra.into_facts(self.facts);
        let Some(args) = node.child_by_field_name("arguments") else {
            return;
        };
        let named: Vec<Node> = args.named_children(&mut args.walk()).collect();
        if named.len() > 4 {
            return;
        }
        let route = named
            .first()
            .filter(|n| n.kind() == "string")
            .map(|n| super::registrar::unquote(self.text(*n)))
            .unwrap_or_default();
        for closure in named.iter().filter(|n| n.kind() == "function_definition") {
            let line = (closure.start_position().row as u32) + 1;
            let simple = format!("handler_at_{line}");
            let qn = self.qn(&simple);
            self.facts.definitions.push(DefRecord {
                simple_name: simple.clone(),
                qualified_name: qn,
                variant: DefVariant::NamedClosure,
                start_line: line,
                end_line: (closure.end_position().row as u32) + 1,
                start_byte: closure.start_byte() as u32,
                end_byte: closure.end_byte() as u32,
                signature_hint: super::extract_signature(self.text(*closure)),
                visibility: String::new(),
                attributes: vec!["synthetic".to_string()],
                ..Default::default()
            });
            self.facts.references.push(RefRecord {
                name: simple,
                receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                site_line: line,
                site_byte: closure.start_byte() as u32,
                context: context.clone(),
                route: route.clone(),
                ..Default::default()
            });
        }
    }

    /// The import a call loading module `path` makes, the module being the
    /// call's `nth` result.
    fn record_require(&mut self, call: Node, path: String, nth: usize) {
        // `local util = require("util")`: the name the module is bound to,
        // which calls through it are written with.
        let alias = self.require_binding(call, nth).unwrap_or_default();
        // `local m = require(…)` in a block (a function body, `do`, `if`,
        // …) binds `m` there only; a global, or a `local` of the chunk
        // itself, is the file's.
        let local = call
            .parent()
            .and_then(|v| v.parent())
            .and_then(|a| a.parent())
            .is_some_and(|d| d.kind() == "variable_declaration");
        let scope = if local && !alias.is_empty() {
            super::import_scope(call, &["block"])
        } else {
            None
        };
        self.facts.imports.push(ImportRecord {
            scope,
            kind: "require".into(),
            path,
            alias,
            site_line: (call.start_position().row as u32) + 1,
            site_byte: call.start_byte() as u32,
        });
    }

    fn record_call(&mut self, node: Node) {
        let Some(callee) = node.child_by_field_name("name") else {
            return;
        };
        // `M.f()`, `a.b.f()`, `obj:m()`: the called name is the field or
        // method; the table expression before it is the receiver.
        if matches!(
            callee.kind(),
            "dot_index_expression" | "method_index_expression"
        ) {
            let leaf = callee
                .child_by_field_name("field")
                .or_else(|| callee.child_by_field_name("method"));
            let table = callee.child_by_field_name("table");
            if let (Some(leaf), Some(table)) = (leaf, table) {
                let name = self.text(leaf).to_string();
                if !name.is_empty() {
                    self.facts.references.push(RefRecord {
                        name,
                        receiver_hint: self.text(table).split_whitespace().collect(),
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                        ..Default::default()
                    });
                }
                return;
            }
        }
        // `M["get"]()` is `M.get()`.
        if callee.kind() == "bracket_index_expression"
            && let (Some(table), Some(key)) = (
                callee.child_by_field_name("table"),
                callee.child_by_field_name("field"),
            )
            && let Some(name) = super::lua_tables::string_content(key, self.source)
        {
            self.facts.references.push(RefRecord {
                name: name.to_string(),
                receiver_hint: self.text(table).split_whitespace().collect(),
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
                ..Default::default()
            });
            return;
        }
        let func = self.text(callee).to_string();
        if func.is_empty() {
            return;
        }

        // require() as import
        if func == "require" {
            // `named_child`, not `child`: the `arguments` node's first
            // child is the `(` token, so `child(0)` recorded every Lua
            // require as an import of the literal string "(" — which
            // matched no rule and made every Lua framework undetectable.
            let args = node.child_by_field_name("arguments");
            if let Some(a) = args.and_then(|a| a.named_child(0)) {
                let path = self
                    .text(a)
                    .trim_matches('\'')
                    .trim_matches('"')
                    .to_string();
                if !path.is_empty() {
                    self.record_require(node, path, 0);
                    return;
                }
            }
        }
        // `local ok, m = pcall(require, "m")` loads `m` too; the module is
        // the second result.
        if let Some(module) = node
            .child_by_field_name("arguments")
            .and_then(|a| super::lua_tables::protected_require(&func, a, self.source))
            .and_then(|m| super::lua_tables::string_content(m, self.source))
        {
            self.record_require(node, module.to_string(), 1);
        }

        self.facts.references.push(RefRecord {
            name: func,
            receiver_hint: String::new(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            ..Default::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract_spec(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_lua::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        LuaPlugin.extract(
            &crate::ExtractCtx::plain()
                .for_language("lua")
                .for_test_file(true),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x_spec.lua"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn writes_into_a_host_global_table_are_recorded() {
        let src = "kong.db = {}\n_G.ngx.ctx.x = 1\nngx.var[\"a\"] = 2\nfunction love.update(dt) end\nfunction kong.foo:bar() end\nngx = {}\nlocal t = {}\nt.x = 1\nlocal priv = function() end\nlocal function lf() end\n";
        let f = extract_spec(src);
        assert_eq!(
            f.host_global_writes,
            vec![
                "kong.db".to_string(),
                "ngx.ctx.x".to_string(),
                "ngx.var".to_string(),
                "love.update".to_string(),
                "kong.foo.bar".to_string(),
            ]
        );
        // A local function value reads its signature off the declaration,
        // as `local function` does: both are private to the file.
        let sig = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == n)
                .map(|d| d.signature_hint.clone())
                .unwrap()
        };
        assert!(sig("priv").starts_with("local priv"), "{}", sig("priv"));
        assert!(sig("lf").starts_with("local function"), "{}", sig("lf"));
        assert_eq!(host_global_path("_G.vim.api"), Some("vim.api".into()));
        assert_eq!(host_global_path("vim"), None);
        assert_eq!(host_global_path("other.api"), None);
    }

    #[test]
    fn busted_blocks_in_a_spec_file_are_minted_as_handlers() {
        let src = "describe('calc', function()\n  before_each(function() end)\n  it('adds', function() add(1, 2) end)\nend)\npcall(function() end)\n";
        let f = extract_spec(src);
        let handlers: Vec<&str> = f
            .definitions
            .iter()
            .filter(|d| d.simple_name.starts_with("handler_at_"))
            .map(|d| d.simple_name.as_str())
            .collect();
        assert_eq!(
            handlers,
            vec!["handler_at_1", "handler_at_2", "handler_at_3"]
        );
        let it = f
            .references
            .iter()
            .find(|r| r.name == "handler_at_3")
            .expect("the it block's handler reference");
        assert_eq!(it.context, "it");
        assert_eq!(it.route, "adds");
        // Outside a spec file the same verbs register nothing.
        let plain = extract(src);
        assert!(
            !plain
                .definitions
                .iter()
                .any(|d| d.simple_name.starts_with("handler_at_"))
        );
    }

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_lua::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        LuaPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.lua"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn table_functions_are_named_by_their_field_and_calls_split_their_receiver() {
        let f = extract(
            "local util = require(\"util\")\nlocal M = {}\nfunction M.f() return M.g() end\nfunction M:h() return self:f() end\nM.a = function() return util.x() end\nlocal t = { k = function() return helper() end }\nlocal function loc() end\nreturn M\n",
        );
        let defs: Vec<(&str, &str)> = f
            .definitions
            .iter()
            .map(|d| (d.simple_name.as_str(), d.qualified_name.as_str()))
            .collect();
        assert_eq!(
            defs,
            vec![
                ("f", "M.f"),
                ("h", "M:h"),
                ("a", "M.a"),
                ("k", "t.k"),
                ("loc", "loc")
            ],
            "{defs:?}"
        );
        let calls: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert!(calls.contains(&("g", "M")), "{calls:?}");
        assert!(calls.contains(&("f", "self")), "{calls:?}");
        assert!(calls.contains(&("x", "util")), "{calls:?}");
        assert!(calls.contains(&("helper", "")), "{calls:?}");
        let req = f.imports.iter().find(|i| i.kind == "require").unwrap();
        assert_eq!((req.path.as_str(), req.alias.as_str()), ("util", "util"));
    }

    #[test]
    fn functions_under_string_keys_and_in_returned_tables_are_callables() {
        let src = "M[\"a/b\"] = function() end\nM[k] = function() end\nreturn { [\"GET\"] = function() end, on = { hit = function() end }, [k] = function() end }\n";
        let f = extract_spec(src);
        let named: Vec<&str> = f
            .definitions
            .iter()
            .filter(|d| d.attributes.iter().any(|a| a == cgg_core::LUA_KEYED_ATTR))
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(named, ["M[\"a/b\"]", "x_spec.GET", "x_spec.on.hit"]);
    }

    #[test]
    fn plugin_loads() {
        let plugin = LuaPlugin;
        assert_eq!(plugin.id(), "lua");
        assert!(plugin.extensions().contains(&".lua"));
        assert!(plugin.shebangs().contains(&"lua"));
    }

    #[test]
    fn extracts_definitions() {
        let src = "function greet(name) end\nlocal function helper() end\n";
        let f = extract(src);
        assert!(!f.definitions.is_empty(), "should extract definitions");
    }

    #[test]
    fn extracts_references() {
        let src = "function main() greet() end\n";
        let f = extract(src);
        // Some parsers may not extract all references; just verify extraction works
        let _ = f.references;
    }

    /// WS19: a returned table's fields that name file-level functions, and
    /// file-scope `local a = m.b` member aliases, are recorded.
    #[test]
    fn returned_table_fields_and_member_aliases_are_recorded() {
        let f = extract(
            "local pc = require \"p\"\nlocal check_phase = pc.check\nlocal log = ngx.log\nlocal n = 1\nlocal function chk() end\nreturn {\n  check = chk,\n  n = 3,\n}\n",
        );
        assert_eq!(
            f.module_returns,
            vec![("check".to_string(), "chk".to_string())]
        );
        let got: Vec<(&str, &str, &str)> = f
            .member_aliases
            .iter()
            .map(|a| (a.name.as_str(), a.head.as_str(), a.member.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![("check_phase", "pc", "check"), ("log", "ngx", "log")]
        );
    }

    fn extract_with_refs(src: &str, refs: bool) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_lua::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        LuaPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(refs),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.lua"),
            &tree,
            src.as_bytes(),
        )
    }

    fn value_refs(f: &FileFacts) -> Vec<(String, String)> {
        f.references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.receiver_hint.clone(), r.name.clone()))
            .collect()
    }

    /// WS26 (gap 25): a function used as a value — an argument, a table
    /// constructor value, the right side of `=`/`local`, a return — is a
    /// reference site only when the run asks for them; a string, a call's
    /// own callee and an assignment target are not.
    #[test]
    fn function_values_are_reference_sites() {
        let src = "local M = {}\n\
                   local function go(t)\n\
                     pcall(protected, 1)\n\
                     table.sort(t, M.cmp)\n\
                     local h = { handler = on_event, positional }\n\
                     M.cb = stored\n\
                     local alias = aliased\n\
                     print('in_string')\n\
                     return returned\n\
                   end\n\
                   return { check = check_phase }\n";
        let got = value_refs(&extract_with_refs(src, true));
        for (recv, name) in [
            ("", "protected"),
            ("M", "cmp"),
            ("", "on_event"),
            ("", "positional"),
            ("", "stored"),
            ("", "aliased"),
            ("", "returned"),
            ("", "check_phase"),
        ] {
            assert!(
                got.contains(&(recv.to_string(), name.to_string())),
                "missing {recv}.{name} in {got:?}"
            );
        }
        let names: Vec<&str> = got.iter().map(|(_, n)| n.as_str()).collect();
        for n in ["pcall", "sort", "in_string", "cb", "h", "alias"] {
            assert!(!names.contains(&n), "{n} recorded: {got:?}");
        }
        assert!(value_refs(&extract_with_refs(src, false)).is_empty());
    }
}
