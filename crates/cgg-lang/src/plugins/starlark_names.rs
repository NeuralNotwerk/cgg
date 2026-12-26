//! What the names of a Starlark file hold ([`StarlarkFacts`]).
//!
//! Every name is looked up in its scope: a name a function assigns,
//! declares or takes as a parameter is that function's throughout its body,
//! a comprehension's variable the comprehension's, any other the file's, and
//! what the file does not bind is the build tool's.

use cgg_core::starlark::{StarExpr, StarSite, StarVar, StarlarkFacts};
use std::collections::HashMap;
use tree_sitter::Node;

/// How deep an expression is read.
const MAX_DEPTH: usize = 40;

pub(super) fn collect(
    root: Node<'_>,
    source: &[u8],
    file_name: Option<&str>,
) -> StarlarkFacts {
    let mut n = Names {
        source,
        facts: StarlarkFacts::default(),
        scopes: Vec::new(),
        function: None,
        declares_repo: matches!(
            file_name,
            Some("MODULE.bazel" | "WORKSPACE" | "WORKSPACE.bazel")
        ),
        modules: Default::default(),
    };
    let mut names = Vec::new();
    n.bound_names(root, &mut names);
    n.open_scope(names, true);
    n.facts.names = n.scopes[0].iter().map(|(k, v)| (k.clone(), *v)).collect();
    n.walk(root);
    n.facts.modules = n.modules.into_inner();
    n.facts
}

struct Names<'s> {
    source: &'s [u8],
    facts: StarlarkFacts,
    /// Innermost last; the first is the file's.
    scopes: Vec<HashMap<String, u32>>,
    /// The function around, by start byte.
    function: Option<u32>,
    declares_repo: bool,
    /// The paths `import_module` is given.
    modules: std::cell::RefCell<Vec<String>>,
}

/// The arguments of a call.
fn args<'t>(call: Node<'t>) -> Vec<Node<'t>> {
    let Some(list) = call.child_by_field_name("arguments") else {
        return Vec::new();
    };
    named(list)
}

fn named<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c)
        .filter(|k| k.kind() != "comment")
        .collect()
}

impl<'s> Names<'s> {
    fn text(&self, n: Node<'_>) -> &'s str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn string(&self, n: Node<'_>) -> Option<String> {
        (n.kind() == "string").then(|| super::registrar::unquote(self.text(n)))
    }

    /// The string a keyword argument of `call` is given.
    fn keyword(&self, call: Node<'_>, key: &str) -> Option<String> {
        args(call)
            .into_iter()
            .filter(|a| a.kind() == "keyword_argument")
            .find(|a| {
                a.child_by_field_name("name")
                    .is_some_and(|n| self.text(n) == key)
            })
            .and_then(|a| self.string(a.child_by_field_name("value")?))
            .filter(|s| !s.is_empty())
    }

    /// The names a scope's own statements bind.
    fn bound_names(&self, n: Node<'_>, out: &mut Vec<String>) {
        for ch in named(n) {
            match ch.kind() {
                "function_definition" => {
                    if let Some(name) = ch.child_by_field_name("name") {
                        out.push(self.text(name).to_string());
                    }
                }
                "lambda"
                | "list_comprehension"
                | "dictionary_comprehension"
                | "set_comprehension"
                | "generator_expression" => {}
                "call" => {
                    for (_, local, _) in self.loaded(ch) {
                        out.push(local);
                    }
                }
                "assignment" | "augmented_assignment" | "for_statement" => {
                    if let Some(left) = ch.child_by_field_name("left") {
                        self.targets(left, out);
                    }
                    self.bound_names(ch, out);
                }
                _ => self.bound_names(ch, out),
            }
        }
    }

    fn targets(&self, n: Node<'_>, out: &mut Vec<String>) {
        match n.kind() {
            "identifier" => out.push(self.text(n).to_string()),
            "pattern_list"
            | "tuple_pattern"
            | "list_pattern"
            | "tuple"
            | "list"
            | "parenthesized_expression" => {
                for ch in named(n) {
                    self.targets(ch, out);
                }
            }
            _ => {}
        }
    }

    /// `load("x.bzl", "f", g = "h")`: the label, and the local name and the
    /// name in that file of each it binds.
    fn loaded(&self, call: Node<'_>) -> Vec<(String, String, String)> {
        let is_load = call
            .child_by_field_name("function")
            .is_some_and(|f| f.kind() == "identifier" && self.text(f) == "load");
        if !is_load {
            return Vec::new();
        }
        let list = args(call);
        let Some(label) = list.first().and_then(|a| self.string(*a)) else {
            return Vec::new();
        };
        list[1..]
            .iter()
            .filter_map(|a| match a.kind() {
                "string" => {
                    let name = self.string(*a)?;
                    Some((label.clone(), name.clone(), name))
                }
                "keyword_argument" => {
                    let local = self.text(a.child_by_field_name("name")?);
                    let name = self.string(a.child_by_field_name("value")?)?;
                    Some((label.clone(), local.to_string(), name))
                }
                _ => None,
            })
            .collect()
    }

    fn open_scope(&mut self, names: Vec<String>, file_level: bool) {
        let mut scope = HashMap::new();
        for name in names {
            scope.entry(name).or_insert_with(|| {
                self.facts.vars.push(StarVar {
                    file_level,
                    values: Vec::new(),
                });
                (self.facts.vars.len() - 1) as u32
            });
        }
        self.scopes.push(scope);
    }

    /// Give a name of the innermost scope a value.
    fn give(&mut self, name: &str, value: StarExpr) {
        if let Some(v) = self.scopes.last().and_then(|s| s.get(name)) {
            self.facts.vars[*v as usize].values.push(value);
        }
    }

    fn bind(&mut self, target: Node<'_>, value: StarExpr) {
        match target.kind() {
            "identifier" => self.give(self.text(target), value),
            "pattern_list"
            | "tuple_pattern"
            | "list_pattern"
            | "tuple"
            | "list"
            | "parenthesized_expression" => {
                let parts = named(target);
                // `for k, v in d.items()`: `v` is an element of `d`.
                let entry_of = match &value {
                    StarExpr::Index(on, None) if parts.len() == 2 => match &**on {
                        StarExpr::Call(items) => match &**items {
                            StarExpr::Member(d, m) if m == "items" => Some(d.clone()),
                            _ => None,
                        },
                        _ => None,
                    },
                    _ => None,
                };
                for (i, part) in parts.into_iter().enumerate() {
                    let v = match (&value, &entry_of) {
                        (_, Some(_)) if i == 0 => StarExpr::Plain,
                        (_, Some(d)) => StarExpr::Index(d.clone(), None),
                        (StarExpr::Table(of), _) => {
                            of.get(i).map_or(StarExpr::Unknown, |(_, e)| e.clone())
                        }
                        (v, _) => StarExpr::Index(Box::new(v.clone()), None),
                    };
                    self.bind(part, v);
                }
            }
            _ => {}
        }
    }

    /// `HANDLERS["k"] = f`: an entry of what `HANDLERS` holds.
    fn written_entry(&mut self, left: Node<'_>, value: &StarExpr) {
        if left.kind() == "subscript"
            && value.leads()
            && let (Some(on), Some(key)) = (
                left.child_by_field_name("value"),
                left.child_by_field_name("subscript"),
            )
            && let StarExpr::Var(v) = self.expr(on, 0)
        {
            let entry = StarExpr::Table(vec![(self.string(key), value.clone())]);
            self.facts.vars[v as usize].values.push(entry);
        }
    }

    fn walk(&mut self, node: Node<'_>) {
        match node.kind() {
            "function_definition" => {
                let start = node.start_byte() as u32;
                if let Some(name) = node.child_by_field_name("name") {
                    self.give(self.text(name), StarExpr::Def(start));
                }
                let around = self.function.replace(start);
                self.walk_function(node);
                self.function = around;
                return;
            }
            "lambda" => {
                self.walk_function(node);
                return;
            }
            "list_comprehension"
            | "dictionary_comprehension"
            | "set_comprehension"
            | "generator_expression" => {
                self.walk_comprehension(node);
                return;
            }
            "assignment" => {
                if let (Some(left), Some(right)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) {
                    let v = self.expr(right, 0);
                    self.written_entry(left, &v);
                    self.bind(left, v);
                    if left.kind() != "identifier" {
                        self.walk(left);
                    }
                    self.walk(right);
                    return;
                }
            }
            "augmented_assignment" => {
                if let (Some(left), Some(right)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) {
                    let v = self.expr(right, 0);
                    self.bind(left, v);
                }
            }
            "for_statement" => {
                if let (Some(left), Some(right)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) {
                    let v = self.expr(right, 0);
                    self.bind(left, StarExpr::Index(Box::new(v), None));
                }
            }
            "return_statement" => {
                if let Some(f) = self.function {
                    let v = node
                        .named_child(0)
                        .map_or(StarExpr::None, |v| self.expr(v, 0));
                    self.facts.results.entry(f).or_default().push(v);
                }
            }
            "call" => {
                self.call(node);
                // The callee has its own record: only what is under it.
                match node.child_by_field_name("function") {
                    Some(f) if f.kind() == "attribute" => {
                        if let Some(on) = f.child_by_field_name("object") {
                            self.walk_object(on);
                        }
                    }
                    Some(f) => self.walk_object(f),
                    None => {}
                }
                for a in args(node) {
                    self.walk(a);
                }
                return;
            }
            "keyword_argument" => {
                if let Some(v) = node.child_by_field_name("value") {
                    self.walk(v);
                }
                return;
            }
            "attribute" => {
                self.value(node);
                if let Some(on) = node.child_by_field_name("object") {
                    self.walk_object(on);
                }
                return;
            }
            "identifier" => {
                self.value(node);
                return;
            }
            _ => {}
        }
        for ch in named(node) {
            self.walk(ch);
        }
    }

    /// What is called, or read a member of: a bare name there is no value.
    fn walk_object(&mut self, on: Node<'_>) {
        if on.kind() != "identifier" {
            self.walk(on);
        }
    }

    /// A `def` or a `lambda`: defaults are read outside it.
    fn walk_function(&mut self, node: Node<'_>) {
        let mut names = Vec::new();
        for p in node
            .child_by_field_name("parameters")
            .map(named)
            .unwrap_or_default()
        {
            let name = match p.kind() {
                "identifier" => Some(p),
                "default_parameter" | "typed_default_parameter" => {
                    if let Some(v) = p.child_by_field_name("value") {
                        self.walk(v);
                    }
                    p.child_by_field_name("name")
                }
                _ => p.named_child(0),
            };
            names.extend(
                name.filter(|n| n.kind() == "identifier")
                    .map(|n| self.text(n).to_string()),
            );
        }
        let params = names.clone();
        let body = node.child_by_field_name("body");
        if let Some(b) = body.filter(|b| b.kind() == "block") {
            self.bound_names(b, &mut names);
        }
        self.open_scope(names, false);
        for p in params {
            self.give(&p, StarExpr::Param(p.clone()));
        }
        if let Some(b) = body {
            self.walk(b);
        }
        self.scopes.pop();
    }

    fn walk_comprehension(&mut self, node: Node<'_>) {
        let parts = named(node);
        let clauses = || parts.iter().filter(|p| p.kind() == "for_in_clause");
        // The first iterable is read outside the comprehension.
        let first = clauses()
            .next()
            .and_then(|c| c.child_by_field_name("right"));
        let outer = first.map(|r| {
            self.walk(r);
            self.expr(r, 0)
        });
        let mut names = Vec::new();
        for left in clauses().filter_map(|c| c.child_by_field_name("left")) {
            self.targets(left, &mut names);
        }
        self.open_scope(names, false);
        for clause in clauses() {
            let (Some(left), Some(right)) = (
                clause.child_by_field_name("left"),
                clause.child_by_field_name("right"),
            ) else {
                continue;
            };
            let v = if Some(right) == first {
                outer.clone().unwrap_or(StarExpr::Unknown)
            } else {
                self.walk(right);
                self.expr(right, 0)
            };
            self.bind(left, StarExpr::Index(Box::new(v), None));
        }
        for p in parts.iter().filter(|p| p.kind() != "for_in_clause") {
            self.walk(*p);
        }
        self.scopes.pop();
    }

    fn call(&mut self, node: Node<'_>) {
        let Some(callee) = node.child_by_field_name("function") else {
            return;
        };
        let loaded = self.loaded(node);
        if let Some((label, ..)) = loaded.first() {
            let load = self.facts.loads.len() as u32;
            self.facts
                .loads
                .push((label.clone(), node.start_byte() as u32));
            for (_, local, name) in loaded {
                self.give(&local, StarExpr::Loaded(load, name));
            }
            return;
        }
        let name = self.text(callee);
        if self.declares_repo && self.scopes.len() == 1 {
            let named = self.keyword(node, "name");
            match name {
                "module" => {
                    let own = self.keyword(node, "repo_name").or_else(|| named.clone());
                    self.facts.own_names.extend(own);
                    self.facts.public_names.extend(named);
                }
                "workspace" => {
                    self.facts.own_names.extend(named.clone());
                    self.facts.public_names.extend(named);
                }
                _ => {}
            }
        }
        let site = |receiver_len: usize, callee: StarExpr| StarSite {
            site_byte: node.start_byte() as u32,
            receiver_len: receiver_len as u32,
            line: node.start_position().row as u32 + 1,
            callee,
        };
        match callee.kind() {
            "identifier" => {
                let e = self.expr(callee, 0);
                self.facts.calls.push(site(0, e));
            }
            "attribute" => {
                let on = callee.child(0).map_or("", |o| self.text(o));
                let e = self.expr(callee, 0);
                self.facts.calls.push(site(on.len(), e));
            }
            // `HANDLERS[kind](x)`, `(a or b)(x)`, `make(f)(x)`.
            "subscript" | "parenthesized_expression" | "call" => {
                let e = self.expr(callee, 0);
                if e.leads() {
                    self.facts.element_calls.push(site(0, e));
                }
            }
            _ => {}
        }
        // `struct(run = _run)`, `ToolInfo(run = _run)`, and what is handed to
        // one as `**fields`.
        let last = name.rsplit('.').next().unwrap_or(name);
        if matches!(name, "struct" | "dict")
            || last == "update"
            || last
                .trim_start_matches('_')
                .starts_with(|c: char| c.is_ascii_uppercase())
        {
            for a in args(node) {
                if a.kind() == "keyword_argument"
                    && let Some(key) = a.child_by_field_name("name")
                    && let Some(v) = a.child_by_field_name("value")
                {
                    let e = self.expr(v, 0);
                    if e.leads() {
                        self.facts.members.push((self.text(key).to_string(), e));
                    }
                }
            }
        }
    }

    /// A name or a member that is read, called or not.
    fn value(&mut self, node: Node<'_>) {
        let e = self.expr(node, 0);
        if e.leads() {
            self.facts.values.push(StarSite {
                site_byte: node.start_byte() as u32,
                receiver_len: node
                    .child_by_field_name("object")
                    .map_or(0, |o| o.end_byte() - o.start_byte())
                    as u32,
                line: node.start_position().row as u32 + 1,
                callee: e,
            });
        }
    }

    fn expr(&self, n: Node<'_>, depth: usize) -> StarExpr {
        if depth > MAX_DEPTH {
            return StarExpr::Unknown;
        }
        let read = |k: Node<'_>| self.expr(k, depth + 1);
        let field = |f: &str| n.child_by_field_name(f);
        match n.kind() {
            "identifier" => {
                let name = self.text(n);
                match self.scopes.iter().rev().find_map(|s| s.get(name)) {
                    Some(v) => StarExpr::Var(*v),
                    None => StarExpr::Builtin(name.to_string()),
                }
            }
            "none" => StarExpr::None,
            "string"
            | "concatenated_string"
            | "integer"
            | "float"
            | "true"
            | "false"
            | "comparison_operator"
            | "not_operator"
            | "unary_operator" => StarExpr::Plain,
            "lambda" => self.forwarded(n, depth),
            "parenthesized_expression" => {
                n.named_child(0).map_or(StarExpr::Unknown, read)
            }
            "attribute" => match (field("object"), field("attribute")) {
                (Some(on), Some(name)) => {
                    StarExpr::Member(Box::new(read(on)), self.text(name).to_string())
                }
                _ => StarExpr::Unknown,
            },
            "subscript" => match (field("value"), field("subscript")) {
                (Some(on), Some(k)) if k.kind() != "slice" => {
                    StarExpr::Index(Box::new(read(on)), self.string(k))
                }
                (Some(on), Some(_)) => read(on),
                _ => StarExpr::Unknown,
            },
            "conditional_expression" => {
                let parts = named(n);
                match parts.as_slice() {
                    [a, _, b] => choice(vec![read(*a), read(*b)]),
                    _ => StarExpr::Unknown,
                }
            }
            "boolean_operator" => match (field("left"), field("right")) {
                (Some(a), Some(b)) => choice(vec![read(a), read(b)]),
                _ => StarExpr::Unknown,
            },
            // `[_a] + [_b]`, `{…} | {…}`.
            "binary_operator" => match (field("left"), field("operator"), field("right"))
            {
                (Some(a), Some(op), Some(b)) if matches!(self.text(op), "+" | "|") => {
                    choice(vec![read(a), read(b)])
                }
                _ => StarExpr::Plain,
            },
            "list" | "tuple" | "set" | "expression_list" | "dictionary" => {
                let items: Vec<(Option<String>, StarExpr)> = named(n)
                    .into_iter()
                    .map(|i| match (i.kind(), i.child_by_field_name("value")) {
                        ("pair", Some(v)) => (
                            i.child_by_field_name("key").and_then(|k| self.string(k)),
                            read(v),
                        ),
                        ("pair" | "dictionary_splat" | "list_splat", _) => {
                            (None, StarExpr::Unknown)
                        }
                        _ => (None, read(i)),
                    })
                    .collect();
                StarExpr::Table(match items.iter().any(|(_, e)| e.leads()) {
                    true => items,
                    // Nothing in it is a function.
                    false => Vec::new(),
                })
            }
            "call" => self.call_expr(n, depth),
            _ => StarExpr::Unknown,
        }
    }

    /// `lambda x: f(self, x)` runs the function `f`; what any other lambda
    /// calls is the function's around it.
    fn forwarded(&self, n: Node<'_>, depth: usize) -> StarExpr {
        let callee = n
            .child_by_field_name("body")
            .filter(|b| b.kind() == "call")
            .and_then(|b| b.child_by_field_name("function"))
            .filter(|f| f.kind() == "identifier");
        let taken = |name: &str| {
            n.child_by_field_name("parameters")
                .map(named)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|p| match p.kind() {
                    "identifier" => Some(p),
                    _ => p.child_by_field_name("name").or_else(|| p.named_child(0)),
                })
                .any(|p| self.text(p) == name)
        };
        match callee {
            Some(f) if !taken(self.text(f)) => {
                StarExpr::Forward(Box::new(self.expr(f, depth + 1)))
            }
            _ => StarExpr::Plain,
        }
    }

    fn call_expr(&self, n: Node<'_>, depth: usize) -> StarExpr {
        let read = |k: Node<'_>| self.expr(k, depth + 1);
        let Some(callee) = n.child_by_field_name("function").map(read) else {
            return StarExpr::Unknown;
        };
        let StarExpr::Builtin(name) = &callee else {
            return StarExpr::Call(Box::new(callee));
        };
        let list = args(n);
        let keywords = || -> Vec<(String, StarExpr)> {
            list.iter()
                .filter(|a| a.kind() == "keyword_argument")
                .filter_map(|a| {
                    let key = self.text(a.child_by_field_name("name")?);
                    Some((key.to_string(), read(a.child_by_field_name("value")?)))
                })
                .collect()
        };
        match (name.as_str(), list.as_slice()) {
            ("struct", _) => StarExpr::Struct {
                members: keywords(),
                open: list.iter().any(|a| a.kind() == "dictionary_splat"),
            },
            ("dict", _) => {
                let mut of: Vec<StarExpr> = vec![StarExpr::Table(
                    keywords().into_iter().map(|(k, v)| (Some(k), v)).collect(),
                )];
                of.extend(list.iter().filter(|a| a.kind() != "keyword_argument").map(
                    |a| match a.kind() {
                        "dictionary_splat" => {
                            a.named_child(0).map_or(StarExpr::Unknown, read)
                        }
                        _ => read(*a),
                    },
                ));
                choice(of)
            }
            ("import_module", [path, ..]) => {
                let Some(path) = self.string(*path) else {
                    return StarExpr::Unknown;
                };
                let mut modules = self.modules.borrow_mut();
                let at = modules.iter().position(|m| *m == path);
                StarExpr::Module(at.unwrap_or_else(|| {
                    modules.push(path);
                    modules.len() - 1
                }) as u32)
            }
            // `Info, _new = provider(init = _init)`: `Info(…)` runs `_init`.
            ("provider", _) => {
                let init = keywords().into_iter().find(|(k, _)| k == "init");
                match init {
                    Some((_, e)) => {
                        StarExpr::Table(vec![(None, e), (None, StarExpr::Plain)])
                    }
                    None => StarExpr::Call(Box::new(callee)),
                }
            }
            ("list" | "tuple" | "sorted" | "reversed" | "set", [of, ..]) => read(*of),
            ("getattr", [on, key, default @ ..]) => {
                let Some(key) = self.string(*key) else {
                    return StarExpr::Unknown;
                };
                let member = StarExpr::Member(Box::new(read(*on)), key);
                match default {
                    [d] => choice(vec![member, read(*d)]),
                    _ => member,
                }
            }
            _ => StarExpr::Call(Box::new(callee)),
        }
    }
}

fn choice(of: Vec<StarExpr>) -> StarExpr {
    match of.as_slice() {
        [_] => of.into_iter().next().unwrap_or(StarExpr::Unknown),
        all if all
            .iter()
            .any(|e| !matches!(e, StarExpr::Plain | StarExpr::None)) =>
        {
            StarExpr::Choice(of)
        }
        _ => StarExpr::Plain,
    }
}
