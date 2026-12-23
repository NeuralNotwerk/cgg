//! Module-level object literals used as namespaces (`export const api = {
//! load() {…}, save: () => {…}, dep }`): which function each key names, for
//! `cgg_resolve::js_objects` and the module lookup to bind `api.save()`.
//!
//! Read are the object a top-level `const`/`let`/`var` holds, the one the
//! module exports (`module.exports = {…}`, `export default {…}`) and an
//! `exports.api = {…}`, with the object literals nested in them. Of what is
//! nested in the module's export only the names, the objects and the
//! shorthand methods are read, not the functions written as values: it is as
//! often a framework's options (`methods`, `computed`).
//! An object written in a function, passed to a call or held in an array is a
//! value like any other and is left alone.

use std::collections::{HashMap, HashSet};

use cgg_core::{JsFunctionForm, JsMember, JsMemberValue, JsObject};
use tree_sitter::Node;

/// Object literals nested deeper than this are not read.
const MAX_LEVELS: usize = 6;

/// The objects of a file, and the names their functions go by.
#[derive(Debug, Default)]
pub(crate) struct Objects {
    pub objects: Vec<JsObject>,
    /// The qualified name of each function a key names, by the start of its
    /// `method_definition` or function value.
    pub names: HashMap<u32, String>,
    /// Bindings that are the module's export as well (`const api =
    /// module.exports = {…}`), with the byte of the declaration.
    pub exported: Vec<(String, u32)>,
    /// The options of what may be a Vuex store, by path, and the names the
    /// store is bound to ([`cgg_core::VuexFacts::stores`]).
    pub stores: Vec<(String, Vec<String>)>,
    /// Bindings the file also uses as a value, and `default`.
    pub held: HashSet<String>,
}

/// Function values a key can name.
pub(crate) fn is_function(kind: &str) -> bool {
    matches!(
        kind,
        "arrow_function" | "function_expression" | "function" | "generator_function"
    )
}

fn text<'s>(n: Node, source: &'s [u8]) -> &'s str {
    n.utf8_text(source).unwrap_or("")
}

/// Through parentheses and TypeScript's type-only wrappers.
pub(super) fn unwrap(mut n: Node<'_>) -> Node<'_> {
    while matches!(
        n.kind(),
        "parenthesized_expression" | "satisfies_expression" | "as_expression"
    ) {
        match n.named_child(0) {
            Some(c) => n = c,
            None => break,
        }
    }
    n
}

/// A plain dotted path (`a.b.c`, `module.exports.api`), as segments.
pub(super) fn path_of<'s>(n: Node, source: &'s [u8]) -> Option<Vec<&'s str>> {
    match n.kind() {
        "identifier" | "this" => Some(vec![text(n, source)]),
        "member_expression" => {
            let mut p = path_of(n.child_by_field_name("object")?, source)?;
            let key = n
                .child_by_field_name("property")
                .filter(|k| k.kind() == "property_identifier")?;
            p.push(text(key, source));
            Some(p)
        }
        _ => None,
    }
}

/// A path as written, as the path of an object: `module.exports.api` and
/// `exports.api` are `api`, `module.exports` itself the empty path.
fn object_path<'s>(segs: &'s [&'s str]) -> &'s [&'s str] {
    match segs {
        ["module", "exports", rest @ ..] | ["exports", rest @ ..] => rest,
        _ => segs,
    }
}

/// An object's path as a write spells it, `exports` aside.
fn written_path(path: &str) -> &str {
    path.strip_prefix('.').unwrap_or(path)
}

struct Reader<'s> {
    source: &'s [u8],
    out: Objects,
    /// Each object's span, for the `this.key = …` its functions write.
    spans: Vec<(u32, u32)>,
}

pub(crate) fn collect(root: Node, source: &[u8]) -> Objects {
    let mut r = Reader {
        source,
        out: Objects::default(),
        spans: Vec::new(),
    };
    let mut c = root.walk();
    for stmt in root.named_children(&mut c) {
        r.statement(stmt);
    }
    if !r.out.objects.is_empty() {
        r.doubts(root);
    }
    r.out
}

impl Reader<'_> {
    fn statement(&mut self, stmt: Node) {
        match stmt.kind() {
            "export_statement" => {
                if let Some(d) = stmt.child_by_field_name("declaration") {
                    self.statement(d);
                } else if let Some(v) = stmt.child_by_field_name("value").map(unwrap) {
                    match v.kind() {
                        "object" => self.object(v, "default", 0),
                        _ => self.store(v, "default"),
                    }
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                let mut c = stmt.walk();
                for d in stmt.named_children(&mut c) {
                    let (Some(name), Some(value)) = (
                        d.child_by_field_name("name"),
                        d.child_by_field_name("value"),
                    ) else {
                        continue;
                    };
                    if name.kind() != "identifier" {
                        continue;
                    }
                    let (value, targets) = self.assigned(unwrap(value));
                    if value.kind() != "object" {
                        self.store(value, text(name, self.source));
                        continue;
                    }
                    let name = text(name, self.source).to_string();
                    if targets.iter().any(|t| t.is_empty()) {
                        self.out
                            .exported
                            .push((name.clone(), stmt.start_byte() as u32));
                    }
                    self.object(value, &name, 0);
                }
            }
            "expression_statement" => {
                let Some(a) = stmt
                    .named_child(0)
                    .filter(|a| a.kind() == "assignment_expression")
                else {
                    return;
                };
                let (value, targets) = self.assigned(a);
                if value.kind() != "object" {
                    if let Some(t) = targets.first() {
                        self.store(value, t);
                    }
                    return;
                }
                // `module.exports = exports = {…}` is the module's export.
                let Some(path) = targets.iter().min_by_key(|t| t.len()) else {
                    return;
                };
                if !path.contains('.') {
                    self.object(value, path, 0);
                }
            }
            _ => {}
        }
    }

    /// The value of a chain of assignments, and the export paths it is
    /// assigned to (`module.exports = {…}`: the empty one).
    fn assigned<'t>(&self, mut v: Node<'t>) -> (Node<'t>, Vec<String>) {
        let mut targets = Vec::new();
        while v.kind() == "assignment_expression" {
            if let Some(segs) = v
                .child_by_field_name("left")
                .and_then(|l| path_of(l, self.source))
                && matches!(segs.as_slice(), ["module", "exports", ..] | ["exports", ..])
            {
                targets.push(object_path(&segs).join("."));
            }
            match v.child_by_field_name("right") {
                Some(r) => v = unwrap(r),
                None => break,
            }
        }
        (v, targets)
    }

    fn object(&mut self, obj: Node, path: &str, level: usize) {
        let at = self.out.objects.len();
        self.out.objects.push(JsObject {
            path: path.to_string(),
            start_byte: obj.start_byte() as u32,
            members: Vec::new(),
            spreads: Vec::new(),
            written: Vec::new(),
        });
        self.spans
            .push((obj.start_byte() as u32, obj.end_byte() as u32));
        // What the module exports goes by its key alone, as `exports.load =
        // …` does.
        let exported = matches!(path, "" | "default");
        // The objects under its keys are as often a framework's options
        // (`methods`, `computed`), whose functions keep the names they have.
        let options = path.starts_with(['.', '<']) || path.starts_with("default.");
        let mut members: Vec<JsMember> = Vec::new();
        let mut spreads: Vec<Option<String>> = Vec::new();
        let mut c = obj.walk();
        for m in obj.named_children(&mut c) {
            let key = match m.kind() {
                "pair" => m.child_by_field_name("key"),
                "method_definition" => m.child_by_field_name("name"),
                "shorthand_property_identifier" => Some(m),
                "spread_element" => None,
                _ => continue,
            };
            let name = key
                .filter(|k| k.kind() != "computed_property_name")
                .map(|k| super::registrar::unquote(text(k, self.source)))
                .filter(|k| !k.is_empty());
            let Some(name) = name else {
                // A spread or a computed key may carry any key before it.
                members.iter_mut().for_each(|m| m.doubtful = true);
                let base = (m.kind() == "spread_element")
                    .then(|| m.named_child(0).map(unwrap))
                    .flatten()
                    .and_then(|v| path_of(v, self.source))
                    .filter(|p| p[0] != "this")
                    .map(|p| p.join("."));
                spreads.push(base);
                continue;
            };
            let full = match exported {
                true => name.clone(),
                false => format!("{path}.{name}"),
            };
            let mut mc = m.walk();
            let accessor = m.kind() == "method_definition"
                && m.children(&mut mc)
                    .any(|k| matches!(k.kind(), "get" | "set"));
            let nested = format!("{path}.{name}");
            let value = self.value(m, &full, &nested, options, level);
            members.retain(|x| x.name != name);
            members.push(JsMember {
                name,
                value,
                // `api.x()` calls what the getter returns.
                doubtful: accessor,
            });
        }
        self.out.objects[at].members = members;
        self.out.objects[at].spreads = spreads;
    }

    /// What the property `m`, whose function goes by `full`, holds. `nested`
    /// is the path of an object there.
    fn value(
        &mut self,
        m: Node,
        full: &str,
        nested: &str,
        options: bool,
        level: usize,
    ) -> JsMemberValue {
        let mut function = |f: Node| {
            let start = f.start_byte() as u32;
            if options {
                return match f.kind() {
                    "method_definition" => JsMemberValue::Function {
                        start,
                        form: JsFunctionForm::Option,
                    },
                    _ => JsMemberValue::Value,
                };
            }
            self.out.names.insert(start, full.to_string());
            JsMemberValue::Function {
                start,
                form: match f.kind() {
                    "method_definition" => JsFunctionForm::Method,
                    "arrow_function" => JsFunctionForm::Arrow,
                    _ if f.child_by_field_name("name").is_some() => JsFunctionForm::Named,
                    _ => JsFunctionForm::Expression,
                },
            }
        };
        match m.kind() {
            "method_definition" => function(m),
            "shorthand_property_identifier" => {
                JsMemberValue::Name(text(m, self.source).to_string())
            }
            _ => {
                let Some(v) = m.child_by_field_name("value").map(unwrap) else {
                    return JsMemberValue::Value;
                };
                match v.kind() {
                    k if is_function(k) => function(v),
                    "object" if level < MAX_LEVELS => {
                        self.object(v, nested, level + 1);
                        JsMemberValue::Object
                    }
                    "identifier" | "member_expression" => match path_of(v, self.source) {
                        Some(p) if p[0] != "this" => JsMemberValue::Name(p.join(".")),
                        _ => JsMemberValue::Value,
                    },
                    "true" => JsMemberValue::True,
                    _ => JsMemberValue::Value,
                }
            }
        }
    }

    /// `new Vuex.Store({…})` or `createStore({…})`, bound to `name`: its
    /// options go by a path no code can write.
    fn store(&mut self, v: Node, name: &str) {
        let callee = match v.kind() {
            "new_expression" => v.child_by_field_name("constructor"),
            "call_expression" => v.child_by_field_name("function"),
            _ => None,
        };
        if !callee.is_some_and(|c| {
            matches!(
                text(c, self.source),
                "Vuex.Store" | "Store" | "Vuex.createStore" | "createStore"
            )
        }) {
            return;
        }
        let Some(options) = v
            .child_by_field_name("arguments")
            .and_then(|a| a.named_child(0))
            .map(unwrap)
            .filter(|o| o.kind() == "object")
        else {
            return;
        };
        let path = format!("<store@{}>", options.start_byte());
        self.object(options, &path, 0);
        self.out.stores.push((path, vec![name.to_string()]));
    }

    /// Marks the members something in the file may write again. Every write
    /// through the name counts, whatever scope it is in.
    fn doubts(&mut self, root: Node) {
        // Whole objects (or bindings), and single keys, by path.
        let mut whole: HashSet<String> = HashSet::new();
        let mut keys: HashSet<String> = HashSet::new();
        let mut own: Vec<(u32, String)> = Vec::new();
        let mut held: HashSet<&str> = HashSet::new();
        let mut stack = vec![root];
        let mut cursor = root.walk();
        while let Some(n) = stack.pop() {
            match n.kind() {
                "assignment_expression" | "augmented_assignment_expression" => {
                    if let Some(l) = n.child_by_field_name("left") {
                        self.written(l, n, &mut whole, &mut keys, &mut own);
                    }
                }
                "unary_expression"
                    if n.child_by_field_name("operator")
                        .is_some_and(|o| o.kind() == "delete") =>
                {
                    if let Some(a) = n.child_by_field_name("argument") {
                        self.written(a, n, &mut whole, &mut keys, &mut own);
                    }
                }
                // `Object.assign(api, …)`, `Object.defineProperty(api, …)`.
                "call_expression"
                    if n.child_by_field_name("function").is_some_and(|f| {
                        matches!(
                            text(f, self.source),
                            "Object.assign"
                                | "Object.defineProperty"
                                | "Object.defineProperties"
                        )
                    }) =>
                {
                    if let Some(p) = n
                        .child_by_field_name("arguments")
                        .and_then(|a| a.named_child(0))
                        .and_then(|a| path_of(a, self.source))
                    {
                        whole.insert(object_path(&p).join("."));
                    }
                }
                "identifier" | "shorthand_property_identifier"
                    if self.used_as_value(n) =>
                {
                    held.insert(text(n, self.source));
                }
                _ => {}
            }
            crate::push_named_children(&mut stack, n, &mut cursor);
        }
        self.out.held = self
            .out
            .objects
            .iter()
            .map(|o| o.path.split('.').next().unwrap_or(""))
            .filter(|p| *p == "default" || held.contains(*p))
            .map(str::to_string)
            .collect();
        // Two objects of one path: which one the name holds is not told.
        let mut seen: HashSet<&str> = HashSet::new();
        for o in &self.out.objects {
            if !seen.insert(&o.path) {
                whole.insert(written_path(&o.path).to_string());
            }
        }
        // Outermost first, so that a doubt reaches the objects inside.
        for (o, (start, end)) in self.out.objects.iter_mut().zip(&self.spans) {
            let all = whole.contains(written_path(&o.path));
            if !o.spreads.is_empty() {
                if all {
                    o.spreads.push(None);
                }
                let under = |k: &String| match written_path(&o.path) {
                    "" => Some(k.clone()),
                    p => Some(k.strip_prefix(p)?.strip_prefix('.')?.to_string()),
                };
                let mut written: Vec<String> = keys
                    .iter()
                    .filter_map(under)
                    .chain(
                        own.iter()
                            .filter(|(at, _)| start <= at && at < end)
                            .map(|(_, k)| k.clone()),
                    )
                    .filter(|k| !k.contains('.'))
                    .collect();
                written.sort();
                written.dedup();
                o.written = written;
            }
            for m in &mut o.members {
                let full = match o.path.as_str() {
                    "" => m.name.clone(),
                    p => format!("{}.{}", written_path(p), m.name),
                };
                m.doubtful |= all
                    || keys.contains(&full)
                    || own
                        .iter()
                        .any(|(at, k)| *k == m.name && start <= at && at < end);
                if m.doubtful && m.value == JsMemberValue::Object {
                    whole.insert(full);
                }
            }
        }
    }

    /// Whether the name `n` stands for its value: not `n.key`, a declaration
    /// or a type, nor the module's named export of it.
    fn used_as_value(&self, n: Node) -> bool {
        let Some(p) = n.parent() else {
            return false;
        };
        let is = |field: &str| {
            p.child_by_field_name(field)
                .is_some_and(|f| f.id() == n.id())
        };
        match p.kind() {
            "member_expression" => false,
            "variable_declarator" => is("value"),
            "assignment_expression" => {
                is("right")
                    && p.child_by_field_name("left")
                        .and_then(|l| path_of(l, self.source))
                        .is_none_or(|l| !matches!(l[0], "module" | "exports"))
            }
            // `export default api`: another module has the object.
            "export_statement" => true,
            "export_specifier" | "type_query" | "import_specifier"
            | "namespace_import" | "import_clause" => false,
            // `module.exports = { api }`.
            "object" => p.parent().is_none_or(|a| {
                a.child_by_field_name("left")
                    .and_then(|l| path_of(l, self.source))
                    .is_none_or(|l| !matches!(l[0], "module" | "exports"))
            }),
            // A parameter of the name.
            "formal_parameters" | "required_parameter" | "optional_parameter" => false,
            "arrow_function" => !is("parameter"),
            _ => true,
        }
    }

    /// Records the write to `left` by the expression `by`.
    fn written(
        &self,
        left: Node,
        by: Node,
        whole: &mut HashSet<String>,
        keys: &mut HashSet<String>,
        own: &mut Vec<(u32, String)>,
    ) {
        match left.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                whole.insert(text(left, self.source).to_string());
            }
            "member_expression" => {
                let Some(p) = path_of(left, self.source) else {
                    return;
                };
                if let ["this", key] = p.as_slice() {
                    own.push((left.start_byte() as u32, key.to_string()));
                    return;
                }
                let mut right = by.child_by_field_name("right").map(unwrap);
                while let Some(a) = right.filter(|v| v.kind() == "assignment_expression")
                {
                    right = a.child_by_field_name("right").map(unwrap);
                }
                // The very assignment that made the object.
                if right.is_some_and(|v| {
                    self.spans.iter().any(|s| s.0 == v.start_byte() as u32)
                }) {
                    return;
                }
                let path = object_path(&p).join(".");
                // `exports.api = api` hands the binding on.
                let handed = matches!(p[0], "exports" | "module")
                    && right.is_some_and(|v| v.kind() == "identifier");
                if !handed || path.is_empty() {
                    whole.insert(path.clone());
                }
                keys.insert(path);
            }
            // `api[key] = …`.
            "subscript_expression" => {
                if let Some(p) = left
                    .child_by_field_name("object")
                    .and_then(|o| path_of(o, self.source))
                {
                    whole.insert(object_path(&p).join("."));
                }
            }
            "array_pattern"
            | "object_pattern"
            | "pair_pattern"
            | "rest_pattern"
            | "assignment_pattern"
            | "object_assignment_pattern"
            | "parenthesized_expression" => {
                let mut c = left.walk();
                for p in left.named_children(&mut c) {
                    self.written(p, by, whole, keys, own);
                }
            }
            _ => {}
        }
    }
}
