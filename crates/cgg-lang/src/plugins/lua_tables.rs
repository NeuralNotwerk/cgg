//! What a Lua file's names, tables and functions hold
//! ([`cgg_core::LuaFacts`]).
//!
//! One walk in source order, as Lua's scopes work: a `local` is in scope
//! from the end of its statement to the end of its block, a `local
//! function` in its own body too, and a name no local binds is a global.
//! Every name is looked up where it is written, so the resolver reads no
//! scope.

use cgg_core::{LuaCall, LuaExpr, LuaFacts, LuaField};
use std::collections::HashMap;
use std::path::Path;
use tree_sitter::Node;

/// How deep an expression is read.
const MAX_DEPTH: usize = 32;

pub(super) fn collect(root: Node, source: &[u8]) -> LuaFacts {
    let mut w = Walk {
        source,
        out: LuaFacts::default(),
        scope: Vec::new(),
        functions: Vec::new(),
        holders: HashMap::new(),
    };
    w.block(root);
    w.out
}

/// The name the table a file returns goes by: the file's stem. Not an
/// `init.lua`'s directory, which may lie above the analysis root.
pub(super) fn module_name(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The text of a string literal (`"x"`, `'x'`, `[[x]]`).
pub(super) fn string_content<'s>(node: Node, source: &'s [u8]) -> Option<&'s str> {
    if node.kind() != "string" {
        return None;
    }
    let content = node.child_by_field_name("content")?;
    content.utf8_text(source).ok().filter(|s| !s.is_empty())
}

/// Whether a table constructor's key is a value (`[k] = v`), not a name.
pub(super) fn computed_key(field: Node<'_>) -> bool {
    field.child(0).is_some_and(|c| c.kind() == "[")
        && field
            .child_by_field_name("name")
            .is_some_and(|k| k.kind() != "string")
}

/// The module `pcall(require, "m")` or `xpcall(require, handler, "m")`
/// loads: the string literal, when the call is one of those.
pub(super) fn protected_require<'t>(
    callee: &str,
    args: Node<'t>,
    source: &[u8],
) -> Option<Node<'t>> {
    let at = match callee {
        "pcall" => 1,
        "xpcall" => 2,
        _ => return None,
    };
    let first = args.named_child(0)?;
    if first.kind() != "identifier" || first.utf8_text(source).ok()? != "require" {
        return None;
    }
    args.named_child(at).filter(|n| n.kind() == "string")
}

struct Walk<'s> {
    source: &'s [u8],
    out: LuaFacts,
    /// The locals in scope, innermost last.
    scope: Vec<(&'s str, u32)>,
    /// The functions around the code being read, by start byte.
    functions: Vec<u32>,
    /// The table an anonymous function is written into, by its start byte:
    /// `{ k = function … }`, `T.k = function …`.
    holders: HashMap<u32, LuaExpr>,
}

fn named<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut c = node.walk();
    node.named_children(&mut c)
        .filter(|n| n.kind() != "comment")
        .collect()
}

/// `f` and `(…)` of a call: its first and last child, which is cheaper to
/// ask for than the fields of those names.
fn call_parts<'t>(call: Node<'t>) -> Option<(Node<'t>, Node<'t>)> {
    let args = call.child(call.child_count().checked_sub(1)? as u32)?;
    (args.kind() == "arguments").then_some((call.child(0)?, args))
}

fn child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut c = node.walk();
    node.named_children(&mut c).find(|n| n.kind() == kind)
}

impl<'s> Walk<'s> {
    fn text(&self, n: Node) -> &'s str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn declare(&mut self, name: &'s str, values: Vec<LuaExpr>) -> u32 {
        let at = self.out.vars.len() as u32;
        self.out.vars.push(values);
        self.scope.push((name, at));
        at
    }

    fn lookup(&self, name: &str) -> LuaExpr {
        match self.scope.iter().rev().find(|(n, _)| *n == name) {
            Some((_, at)) => LuaExpr::Var(*at),
            None if name == cgg_core::stdlib::LUA_GLOBAL_TABLE => LuaExpr::Unknown,
            None => LuaExpr::Global(name.to_string()),
        }
    }

    /// The statements of a block, then its locals go out of scope.
    fn block(&mut self, node: Node<'_>) {
        let outer = self.scope.len();
        self.children(node);
        self.scope.truncate(outer);
    }

    fn children(&mut self, node: Node<'_>) {
        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                let child = c.node();
                // A token holds nothing; a string's parts are text.
                if child.child_count() > 0 && child.kind() != "string" {
                    self.visit(child);
                }
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    fn visit(&mut self, node: Node<'_>) {
        match node.kind() {
            "block" => self.block(node),
            "variable_declaration" => self.local(node),
            "assignment_statement" => self.assignment(node),
            "function_declaration" => self.function_declaration(node),
            "function_definition" => {
                let owner = self.holders.remove(&(node.start_byte() as u32));
                let owner = owner.map(|on| (on, false));
                self.function(node, owner);
            }
            "for_statement" => {
                let outer = self.scope.len();
                if let Some(clause) = node.child_by_field_name("clause") {
                    self.children(clause);
                    let names = match child_of_kind(clause, "variable_list") {
                        Some(list) => named(list),
                        None => clause.child_by_field_name("name").into_iter().collect(),
                    };
                    for n in names {
                        self.declare(self.text(n), vec![LuaExpr::Unknown]);
                    }
                }
                if let Some(body) = node.child_by_field_name("body") {
                    self.block(body);
                }
                self.scope.truncate(outer);
            }
            "return_statement" => {
                let value = child_of_kind(node, "expression_list")
                    .and_then(|l| l.named_child(0))
                    .map_or(LuaExpr::Nil, |v| self.expr(v, 0));
                match self.functions.last() {
                    Some(f) => self.out.results.entry(*f).or_default().push(value),
                    None => self.out.returns.push(value),
                }
                self.children(node);
            }
            "function_call" => {
                self.call(node);
                self.children(node);
            }
            "table_constructor" => {
                self.table(node);
                self.children(node);
            }
            _ => self.children(node),
        }
    }

    /// `local a, b = x, y`: the values are read before the names exist.
    fn local(&mut self, node: Node<'_>) {
        let (names, values) = match child_of_kind(node, "assignment_statement") {
            Some(a) => {
                let values = child_of_kind(a, "expression_list");
                if let Some(v) = values {
                    self.children(v);
                }
                (child_of_kind(a, "variable_list"), values)
            }
            None => (child_of_kind(node, "variable_list"), None),
        };
        let names: Vec<Node> = names
            .map(named)
            .unwrap_or_default()
            .into_iter()
            .filter(|n| n.kind() == "identifier")
            .collect();
        let values = self.values(values, names.len());
        for (i, n) in names.iter().enumerate() {
            let held = values.get(i).cloned().into_iter().collect();
            self.declare(self.text(*n), held);
        }
    }

    /// What each of `want` names on the left gets: a call in last place
    /// spreads its results over the names left.
    fn values(&self, list: Option<Node<'_>>, want: usize) -> Vec<LuaExpr> {
        let Some(list) = list else {
            return Vec::new();
        };
        let nodes = named(list);
        let mut out: Vec<LuaExpr> = nodes.iter().map(|v| self.expr(*v, 0)).collect();
        if let Some(last) = nodes.last()
            && matches!(last.kind(), "function_call" | "vararg_expression")
        {
            let module = call_parts(*last)
                .and_then(|(f, a)| protected_require(self.text(f), a, self.source))
                .and_then(|m| string_content(m, self.source));
            for i in out.len()..want {
                // `local ok, m = pcall(require, "m")`.
                out.push(match module {
                    Some(m) if i == nodes.len() => LuaExpr::Require(m.to_string()),
                    _ => LuaExpr::Unknown,
                });
            }
        }
        out
    }

    fn assignment(&mut self, node: Node<'_>) {
        let targets = child_of_kind(node, "variable_list")
            .map(named)
            .unwrap_or_default();
        let list = child_of_kind(node, "expression_list");
        let nodes = list.map(named).unwrap_or_default();
        let values = self.values(list, targets.len());
        for (i, t) in targets.iter().enumerate() {
            let value = values.get(i).cloned().unwrap_or(LuaExpr::Nil);
            // `x = x or { … }`: the same table, made on first use.
            let default = nodes.get(i).and_then(|v| self.default_table(*t, *v));
            if let Some(v) = nodes.get(i).filter(|v| v.kind() == "function_definition")
                && let Some((on, _)) = self.member_parts(*t, 0)
            {
                self.holders.insert(v.start_byte() as u32, on);
            }
            self.assign(*t, value, default);
        }
        self.children(node);
    }

    /// The `{ … }` of `t = t or { … }`.
    fn default_table(&self, target: Node<'_>, value: Node<'_>) -> Option<LuaExpr> {
        if value.kind() != "binary_expression" || !self.is_or(value) {
            return None;
        }
        let left = value.child_by_field_name("left")?;
        let right = value.child_by_field_name("right")?;
        (self.text(left) == self.text(target) && right.kind() == "table_constructor")
            .then(|| LuaExpr::Table(right.start_byte() as u32))
    }

    fn is_or(&self, binary: Node<'_>) -> bool {
        let mut c = binary.walk();
        binary.children(&mut c).any(|n| n.kind() == "or")
    }

    fn assign(&mut self, target: Node<'_>, value: LuaExpr, default: Option<LuaExpr>) {
        match target.kind() {
            "identifier" => {
                let name = self.text(target);
                match (self.lookup(name), default) {
                    (LuaExpr::Var(at), Some(table)) => {
                        self.out.vars[at as usize] = vec![table];
                    }
                    (LuaExpr::Var(at), None) => {
                        self.out.vars[at as usize].push(value);
                    }
                    (LuaExpr::Global(name), default) => {
                        self.out.globals.push((name, default.unwrap_or(value)));
                    }
                    _ => {}
                }
            }
            "dot_index_expression" | "bracket_index_expression" => {
                match self.member_parts(target, 0) {
                    Some((LuaExpr::Unknown, key)) if self.on_globals(target) => {
                        self.out.globals.push((key, default.unwrap_or(value)));
                    }
                    Some((on, key)) if on.known() => {
                        let value = default.unwrap_or(value);
                        self.out.fields.push(LuaField { on, key, value });
                    }
                    Some(_) => {}
                    // `t[k] = v` adds a member no name shows.
                    None => {
                        let on = target
                            .child_by_field_name("table")
                            .map_or(LuaExpr::Unknown, |t| self.expr(t, 0));
                        if on.known() {
                            self.out.open.push(on);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Whether `node` is a member of the table of globals.
    fn on_globals(&self, node: Node<'_>) -> bool {
        node.child_by_field_name("table")
            .is_some_and(|t| self.text(t) == cgg_core::stdlib::LUA_GLOBAL_TABLE)
    }

    /// The table and the key of `t.k`, `t["k"]` or `t:k`.
    fn member_parts(&self, node: Node<'_>, depth: usize) -> Option<(LuaExpr, String)> {
        let on = node.child(0)?;
        let key = match node.kind() {
            "method_index_expression" | "dot_index_expression" => {
                let last = node.child_count().checked_sub(1)?;
                self.text(node.child(last as u32)?).to_string()
            }
            "bracket_index_expression" => {
                string_content(node.child_by_field_name("field")?, self.source)?
                    .to_string()
            }
            _ => return None,
        };
        Some((self.expr(on, depth + 1), key))
    }

    fn function_declaration(&mut self, node: Node<'_>) {
        let func = LuaExpr::Func(node.start_byte() as u32);
        let Some(name) = node.child_by_field_name("name") else {
            return self.function(node, None);
        };
        if name.kind() == "identifier" {
            let local = node.child(0).is_some_and(|c| c.kind() == "local");
            let name = self.text(name);
            if local {
                self.declare(name, vec![func]);
            } else {
                match self.lookup(name) {
                    LuaExpr::Var(at) => self.out.vars[at as usize].push(func),
                    LuaExpr::Global(g) => self.out.globals.push((g, func)),
                    _ => {}
                }
            }
            return self.function(node, None);
        }
        let Some((on, key)) = self.member_parts(name, 0) else {
            return self.function(node, None);
        };
        if on == LuaExpr::Unknown && self.on_globals(name) {
            self.out.globals.push((key, func));
        } else if on.known() {
            self.out.fields.push(LuaField {
                on: on.clone(),
                key,
                value: func,
            });
        }
        self.function(node, Some((on, name.kind() == "method_index_expression")));
    }

    /// A function's parameters and body. `owner` is the table it is stored
    /// in, and whether it is written with `:`, which declares `self`.
    fn function(&mut self, node: Node<'_>, owner: Option<(LuaExpr, bool)>) {
        let outer = self.scope.len();
        let (table, method) = match owner {
            Some((t, m)) => (Some(t), m),
            None => (None, false),
        };
        if method {
            let at = self.declare("self", table.clone().into_iter().collect());
            self.out.selves.push(at);
        }
        if let Some(params) = node.child_by_field_name("parameters") {
            for (i, p) in named(params).into_iter().enumerate() {
                if p.kind() != "identifier" {
                    continue;
                }
                // `function T.m(self)` is `function T:m()`.
                let holds_owner = i == 0 && !method && self.text(p) == "self";
                let value = table.clone().filter(|_| holds_owner);
                let selves = value.is_some();
                let at =
                    self.declare(self.text(p), vec![value.unwrap_or(LuaExpr::Unknown)]);
                if selves {
                    self.out.selves.push(at);
                }
            }
        }
        self.functions.push(node.start_byte() as u32);
        if let Some(body) = node.child_by_field_name("body") {
            self.block(body);
        }
        self.functions.pop();
        self.scope.truncate(outer);
    }

    /// What a table constructor's keys hold.
    fn table(&mut self, node: Node<'_>) {
        let on = LuaExpr::Table(node.start_byte() as u32);
        let mut computed = false;
        let mut c = node.walk();
        for f in node.named_children(&mut c).filter(|n| n.kind() == "field") {
            let (Some(k), Some(v)) = (
                f.child_by_field_name("name"),
                f.child_by_field_name("value"),
            ) else {
                continue;
            };
            if v.kind() == "function_definition" {
                self.holders.insert(v.start_byte() as u32, on.clone());
            }
            let key = match k.kind() {
                "identifier" if !computed_key(f) => self.text(k),
                "string" => match string_content(k, self.source) {
                    Some(k) => k,
                    None => continue,
                },
                "number" => continue,
                _ => {
                    computed = true;
                    continue;
                }
            };
            let value = match v.kind() {
                "string" | "number" | "true" | "false" => continue,
                _ => self.expr(v, 0),
            };
            self.out.fields.push(LuaField {
                on: on.clone(),
                key: key.to_string(),
                value,
            });
        }
        if computed {
            self.out.open.push(on);
        }
    }

    fn call(&mut self, node: Node<'_>) {
        let Some((name, args)) = call_parts(node) else {
            return;
        };
        let callee = self.expr(name, 0);
        let text = self.text(name);
        if callee == LuaExpr::Global("setmetatable".into()) {
            if let Some((target, index)) = self.meta_parts(args, 0)
                && target.known()
            {
                self.out.metas.push((target, index));
            }
        } else {
            let before = self.out.open.len();
            for a in named(args) {
                let a = self.expr(a, 0);
                if a.known() && !matches!(a, LuaExpr::Func(_) | LuaExpr::Require(_)) {
                    self.out.open.push(a);
                }
            }
            // `Class:include(Mixin)`.
            if self.out.open.len() > before
                && let LuaExpr::Member(on, _) = &callee
            {
                self.out.open.push((**on).clone());
            }
        }
        if !callee.known() || text == "require" {
            return;
        }
        let receiver_len = match name.kind() {
            "dot_index_expression"
            | "method_index_expression"
            | "bracket_index_expression" => name.child(0).map_or(0, |t| {
                self.text(t)
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .map(char::len_utf8)
                    .sum::<usize>()
            }),
            _ => 0,
        };
        self.out.calls.push(LuaCall {
            site_byte: node.start_byte() as u32,
            receiver_len: receiver_len as u32,
            callee,
        });
    }

    /// The table of `setmetatable(t, mt)` and what `mt.__index` is.
    fn meta_parts(&self, args: Node<'_>, depth: usize) -> Option<(LuaExpr, LuaExpr)> {
        let args = named(args);
        let target = self.expr(*args.first()?, depth + 1);
        let meta = self.expr(*args.get(1)?, depth + 1);
        Some((target, meta.member("__index")))
    }

    fn expr(&self, node: Node<'_>, depth: usize) -> LuaExpr {
        if depth > MAX_DEPTH {
            return LuaExpr::Unknown;
        }
        match node.kind() {
            "nil" => LuaExpr::Nil,
            "identifier" => self.lookup(self.text(node)),
            "table_constructor" => LuaExpr::Table(node.start_byte() as u32),
            "function_definition" => LuaExpr::Func(node.start_byte() as u32),
            "parenthesized_expression" => node
                .named_child(0)
                .map_or(LuaExpr::Unknown, |n| self.expr(n, depth + 1)),
            "dot_index_expression"
            | "bracket_index_expression"
            | "method_index_expression" => match self.member_parts(node, depth) {
                // `_G.name` is the global.
                Some((LuaExpr::Unknown, key)) if self.on_globals(node) => {
                    LuaExpr::Global(key)
                }
                Some((on, key)) if on.known() => on.member(key),
                _ => LuaExpr::Unknown,
            },
            "function_call" => {
                let Some((name, args)) = call_parts(node) else {
                    return LuaExpr::Unknown;
                };
                let at = node.end_byte() as u32 - 1;
                let callee = self.expr(name, depth + 1);
                if let LuaExpr::Global(g) = &callee {
                    match g.as_str() {
                        "require" => {
                            return args
                                .named_child(0)
                                .and_then(|a| string_content(a, self.source))
                                .map_or(LuaExpr::Unknown, |m| {
                                    LuaExpr::Require(m.to_string())
                                });
                        }
                        "setmetatable" => {
                            return self.meta_parts(args, depth).map_or(
                                LuaExpr::Unknown,
                                |(target, index)| LuaExpr::Meta {
                                    target: Box::new(target),
                                    index: Box::new(index),
                                    at,
                                },
                            );
                        }
                        // `assert(x)` is `x`.
                        "assert" => {
                            return args
                                .named_child(0)
                                .map_or(LuaExpr::Unknown, |a| self.expr(a, depth + 1));
                        }
                        _ => {}
                    }
                }
                if !callee.known() {
                    return LuaExpr::Unknown;
                }
                LuaExpr::Call {
                    callee: Box::new(callee),
                    method: name.kind() == "method_index_expression",
                    args: named(args)
                        .into_iter()
                        .map(|a| self.expr(a, depth + 1))
                        .filter(LuaExpr::known)
                        .collect(),
                    at,
                }
            }
            _ => LuaExpr::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(src: &str) -> LuaFacts {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_lua::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        collect(tree.root_node(), src.as_bytes())
    }

    #[test]
    fn a_name_is_looked_up_where_it_is_written() {
        let f =
            read("f()\nlocal function f() end\nf()\ndo local f = nil; f() end\nf()\n");
        let callees: Vec<_> = f.calls.iter().map(|c| c.callee.clone()).collect();
        assert_eq!(
            callees,
            [
                LuaExpr::Global("f".into()),
                LuaExpr::Var(0),
                LuaExpr::Var(1),
                LuaExpr::Var(0),
            ]
        );
    }

    #[test]
    fn a_protected_require_gives_its_second_name_the_module() {
        let f = read(
            "local ok, m = pcall(require, 'a.b')\nlocal yes, n = xpcall(require, h, 'c')\nlocal no, k = pcall(load, 'd')\n",
        );
        assert_eq!(f.vars[1], [LuaExpr::Require("a.b".into())]);
        assert_eq!(f.vars[3], [LuaExpr::Require("c".into())]);
        assert!(!f.vars[5].iter().any(LuaExpr::known), "{:?}", f.vars[5]);
    }

    #[test]
    fn a_computed_key_leaves_its_table_open() {
        let f =
            read("local a = { [k] = f }\nlocal b = {}\nb[k] = f\nlocal c = { x = f }\n");
        assert_eq!(f.open, [LuaExpr::Table(10), LuaExpr::Var(1)]);
        assert_eq!(f.fields.len(), 1);
        assert_eq!(f.fields[0].key, "x");
    }

    #[test]
    fn self_is_the_table_the_method_is_written_in() {
        let f = read(
            "local T = {}\nfunction T:a() end\nT.b = function(self) end\nfunction T.c(o) end\n",
        );
        assert_eq!(f.selves, [1, 2]);
        assert_eq!(f.vars[1], [LuaExpr::Var(0)]);
        assert_eq!(f.vars[2], [LuaExpr::Var(0)]);
        assert_eq!(f.vars[3], [LuaExpr::Unknown]);
    }
}
