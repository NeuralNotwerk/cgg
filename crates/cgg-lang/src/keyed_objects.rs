//! The objects a Python file keeps in dicts it builds.
//!
//! `AGENTS = {"writer": Writer(), "editor": Editor()}` is the only thing
//! that says what `AGENTS[name].run()` may reach, in this file or in one
//! that imports `AGENTS`. Every write of the dict is recorded: a literal,
//! `dict(k=…)`, a comprehension's one value, `AGENTS[k] = …`. A write whose
//! value cgg cannot read (`AGENTS.update(more)`, a rebinding to a call's
//! result) is recorded as one of unknown class, which types nothing.
//!
//! A value that names a function (`{"load": load}`, `{"run": writer.run}`)
//! is recorded with that name, and so are functions held as attributes:
//! `Api.load = load`, `SimpleNamespace(load=load)`.

use std::collections::HashSet;

use cgg_core::{FileFacts, KeyedObject};
use tree_sitter::{Node, TreeCursor};

/// What a dict written where it is read is called ([`KeyedObject::container`]).
pub(crate) fn inline_dict(dict: Node) -> String {
    format!("{{{}}}", dict.start_byte())
}

/// `types.SimpleNamespace(load=f)`, read as `ns.load`.
fn is_namespace(callee: &str) -> bool {
    matches!(callee, "SimpleNamespace" | "types.SimpleNamespace")
}

/// The object and the attribute of an assignment to one (`Api.load = …`),
/// `self` aside.
pub(crate) fn member_target<'s>(
    left: Node,
    source: &'s [u8],
) -> Option<(&'s str, &'s str)> {
    if left.kind() != "attribute" {
        return None;
    }
    let object = left
        .child_by_field_name("object")
        .filter(|o| o.kind() == "identifier")?
        .utf8_text(source)
        .ok()?;
    let field = left
        .child_by_field_name("attribute")?
        .utf8_text(source)
        .ok()?;
    (!matches!(object, "self" | "cls")).then_some((object, field))
}

fn starts_uppercase(s: &str) -> bool {
    s.starts_with(|c: char| c.is_uppercase())
}

/// What encloses a node: its span, and whether it is a class body.
#[derive(Clone, Copy)]
struct Scope {
    class: bool,
    module: bool,
    start: u32,
    end: u32,
}

/// Records the file's keyed objects into `facts.keyed_objects`.
/// `class_of` reads the class a value expression constructs.
pub(crate) fn record(
    facts: &mut FileFacts,
    root: Node,
    source: &[u8],
    class_of: &dyn Fn(Node) -> Option<String>,
    assigns_members: bool,
) {
    let text = std::str::from_utf8(source).unwrap_or("");
    if !assigns_members
        && !text.contains('{')
        && !text.contains("dict(")
        && !text.contains("SimpleNamespace(")
    {
        return;
    }
    let mut out: Vec<KeyedObject> = Vec::new();
    let top = Scope {
        class: false,
        module: true,
        start: root.start_byte() as u32,
        end: root.end_byte() as u32,
    };
    let mut w = Writer {
        facts,
        source,
        class_of,
        out: &mut out,
        named: named_functions(facts),
    };
    w.walk(&mut root.walk(), &mut vec![top]);
    // A dict no value of which is known types nothing.
    let known: std::collections::BTreeSet<(String, u32)> = out
        .iter()
        .filter(|o| !o.class.is_empty() || !o.value.is_empty())
        .map(|o| (o.container.clone(), o.start_byte))
        .collect();
    out.retain(|o| known.contains(&(o.container.clone(), o.start_byte)));
    out.sort_by(|a, b| {
        (&a.container, a.start_byte, &a.key, &a.class, a.value_byte).cmp(&(
            &b.container,
            b.start_byte,
            &b.key,
            &b.class,
            b.value_byte,
        ))
    });
    out.dedup();
    facts.keyed_objects = out;
}

/// The names a value may call a function by: those the file defines or
/// imports.
pub(crate) fn named_functions(facts: &FileFacts) -> HashSet<&str> {
    let mut out: HashSet<&str> = facts
        .definitions
        .iter()
        .map(|d| d.simple_name.as_str())
        .collect();
    for i in &facts.imports {
        if i.kind == "from-import" {
            out.extend(i.alias.split(',').map(|item| {
                let item = item.trim();
                item.rsplit_once(" as ").map_or(item, |(_, a)| a.trim())
            }));
        } else if i.alias.is_empty() {
            out.insert(i.path.trim().split('.').next().unwrap_or(""));
        } else {
            out.insert(i.alias.trim());
        }
    }
    out
}

/// What an entry holds.
#[derive(Default)]
struct Held {
    class: String,
    value: String,
    method_of: String,
    byte: u32,
}

struct Writer<'a, 'o> {
    facts: &'a FileFacts,
    source: &'a [u8],
    class_of: &'a dyn Fn(Node) -> Option<String>,
    out: &'o mut Vec<KeyedObject>,
    named: HashSet<&'a str>,
}

impl Writer<'_, '_> {
    /// In source order: a write into a dict is attributed to the scope
    /// that already holds it.
    fn walk(&mut self, cursor: &mut TreeCursor, scopes: &mut Vec<Scope>) {
        let node = cursor.node();
        let kind = node.kind();
        let opens = matches!(kind, "function_definition" | "class_definition" | "lambda");
        if opens {
            scopes.push(Scope {
                class: kind == "class_definition",
                module: false,
                start: node.start_byte() as u32,
                end: node.end_byte() as u32,
            });
        }
        match kind {
            "assignment" => self.assignment(node, scopes),
            "augmented_assignment" => {
                if let Some(c) = node.child_by_field_name("left") {
                    self.opaque(c, scopes);
                }
            }
            "call" => self.call(node, scopes),
            // `{"load": f}["load"]()`: the dict is named by its place.
            "subscript" => {
                if let Some(d) = node
                    .child_by_field_name("value")
                    .filter(|d| d.kind() == "dictionary")
                    && let Some(s) = scopes.last().copied()
                {
                    self.dict(d, &inline_dict(d), s);
                }
            }
            _ => {}
        }
        if cursor.goto_first_child() {
            loop {
                let k = cursor.node();
                // Leaves hold nothing to record.
                if k.is_named() && k.named_child_count() > 0 {
                    self.walk(cursor, scopes);
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
            cursor.goto_parent();
        }
        if opens {
            scopes.pop();
        }
    }

    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }

    /// The dict an expression names, with the scope the name holds in.
    fn container(&self, n: Node, scopes: &[Scope]) -> Option<(String, Scope)> {
        let innermost = *scopes.last()?;
        match n.kind() {
            // A class body's `agents = {…}` is read as `self.agents`.
            "identifier" if innermost.class => {
                Some((format!("self.{}", self.text(n)), innermost))
            }
            "identifier" => Some((self.text(n).to_string(), innermost)),
            "attribute" => {
                let o = n.child_by_field_name("object")?;
                let field = n.child_by_field_name("attribute")?;
                let class = scopes.iter().rev().find(|s| s.class)?;
                (o.kind() == "identifier" && self.text(o) == "self")
                    .then(|| (format!("self.{}", self.text(field)), *class))
            }
            _ => None,
        }
    }

    /// The scope a write *into* the dict `name` means: the innermost one
    /// already holding it (`AGENTS[k] = v` in a function writes the
    /// module's), else its own.
    fn owner(&self, name: &str, own: Scope, scopes: &[Scope]) -> Scope {
        scopes
            .iter()
            .rev()
            .find(|s| {
                self.out
                    .iter()
                    .any(|o| o.container == name && o.start_byte == s.start)
            })
            .copied()
            // `AGENTS[k] = v` never binds the name: with nothing nearer
            // it is the module's.
            .or_else(|| {
                (!name.starts_with("self."))
                    .then(|| scopes.first().copied())
                    .flatten()
            })
            .unwrap_or(own)
    }

    fn push(&mut self, name: &str, s: Scope, key: Option<String>, held: Held) {
        self.out.push(KeyedObject {
            container: name.to_string(),
            key,
            class: held.class,
            value: held.value,
            method_of: held.method_of,
            value_byte: held.byte,
            member: false,
            start_byte: s.start,
            end_byte: s.end,
            module_level: s.module,
        });
    }

    /// The object, function or method a value is.
    fn held(&self, v: Node) -> Held {
        let class = self.class(v);
        let mut held = Held {
            class,
            byte: v.start_byte() as u32,
            ..Held::default()
        };
        if !held.class.is_empty() {
            return held;
        }
        match v.kind() {
            "identifier" if self.named.contains(self.text(v)) => {
                held.value = self.text(v).to_string();
            }
            "attribute" => {
                let (Some(o), Some(m)) = (
                    v.child_by_field_name("object"),
                    v.child_by_field_name("attribute"),
                ) else {
                    return held;
                };
                let object = self.text(o);
                if object == "self" {
                    held.value = self.text(v).to_string();
                    return held;
                }
                let class = self.class(o);
                if !class.is_empty() {
                    held.value = self.text(m).to_string();
                    held.method_of = class;
                } else if matches!(o.kind(), "identifier" | "attribute")
                    && self
                        .named
                        .contains(object.split('.').next().unwrap_or(object))
                {
                    held.value = self.text(v).to_string();
                }
            }
            _ => {}
        }
        held
    }

    /// The class a value holds: one it constructs, or the one type of a
    /// local or field it names. Empty when unknown.
    fn class(&self, v: Node) -> String {
        if let Some(c) = (self.class_of)(v) {
            return c;
        }
        if !matches!(v.kind(), "identifier" | "attribute") {
            return String::new();
        }
        let name = self.text(v);
        let mut found = self
            .facts
            .local_types
            .iter()
            .filter(|t| t.var_name == name)
            .map(|t| t.type_name.as_str());
        match found.next() {
            Some(t)
                if t.starts_with(|c: char| c.is_ascii_uppercase())
                    && found.all(|o| o == t) =>
            {
                t.to_string()
            }
            _ => String::new(),
        }
    }

    fn assignment(&mut self, node: Node, scopes: &[Scope]) {
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        if left.kind() == "subscript" {
            let (Some(c), Some(k)) = (
                left.child_by_field_name("value"),
                left.child_by_field_name("subscript"),
            ) else {
                return;
            };
            if let Some((name, own)) = self.container(c, scopes) {
                let s = self.owner(&name, own, scopes);
                let key = crate::plugins::python::plain_string(k, self.source);
                let held = self.held(right);
                self.push(&name, s, key, held);
            }
            return;
        }
        // `Api.load = f`: a function held as an attribute of a class, a
        // module or an object. `self.x = …` names a field (below).
        if let Some((name, field)) = member_target(left, self.source) {
            let held = self.held(right);
            if held.value.is_empty() {
                return;
            }
            let own = scopes.last().copied();
            let own = own.filter(|s| !s.class && !starts_uppercase(name));
            if let Some(s) = own.or_else(|| scopes.first().copied()) {
                let (name, field) = (name.to_string(), field.to_string());
                self.push(&name, s, Some(field), held);
                self.member_last();
            }
            return;
        }
        let Some((name, s)) = self.container(left, scopes) else {
            return;
        };
        self.dict(right, &name, s);
    }

    /// The last entry pushed is read as an attribute.
    fn member_last(&mut self) {
        if let Some(o) = self.out.last_mut() {
            o.member = true;
        }
    }

    /// The entries a dict expression assigned to `name` holds.
    fn dict(&mut self, value: Node, name: &str, s: Scope) {
        let mut c = value.walk();
        match value.kind() {
            "dictionary" => {
                let items: Vec<Node> = value.named_children(&mut c).collect();
                for p in items {
                    match (
                        p.kind(),
                        p.child_by_field_name("key"),
                        p.child_by_field_name("value"),
                    ) {
                        ("pair", Some(k), Some(v)) => {
                            let key =
                                crate::plugins::python::plain_string(k, self.source);
                            let held = self.held(v);
                            self.push(name, s, key, held);
                        }
                        ("comment", _, _) => {}
                        _ => self.push(name, s, None, Held::default()),
                    }
                }
            }
            "dictionary_comprehension" => {
                let v = value
                    .child_by_field_name("body")
                    .and_then(|p| p.child_by_field_name("value"));
                let held = v.map(|v| self.held(v)).unwrap_or_default();
                self.push(name, s, None, held);
            }
            "call"
                if value.child_by_field_name("function").is_some_and(|f| {
                    self.text(f) == "dict" || is_namespace(self.text(f))
                }) && !self
                    .facts
                    .definitions
                    .iter()
                    .any(|d| d.simple_name == "dict") =>
            {
                let Some(args) = value.child_by_field_name("arguments") else {
                    return;
                };
                let namespace = value
                    .child_by_field_name("function")
                    .is_some_and(|f| is_namespace(self.text(f)));
                let mut c = args.walk();
                let items: Vec<Node> = args.named_children(&mut c).collect();
                for a in items {
                    match (
                        a.kind(),
                        a.child_by_field_name("name"),
                        a.child_by_field_name("value"),
                    ) {
                        ("keyword_argument", Some(k), Some(v)) => {
                            let key = Some(self.text(k).to_string());
                            let held = self.held(v);
                            self.push(name, s, key, held);
                            if namespace {
                                self.member_last();
                            }
                        }
                        ("comment", _, _) => {}
                        _ => self.push(name, s, None, Held::default()),
                    }
                }
            }
            _ => self.push(name, s, None, Held::default()),
        }
    }

    /// A write of `target` cgg cannot read the value of.
    fn opaque(&mut self, target: Node, scopes: &[Scope]) {
        if let Some((name, own)) = self.container(target, scopes) {
            let s = self.owner(&name, own, scopes);
            self.push(&name, s, None, Held::default());
        }
    }

    fn call(&mut self, node: Node, scopes: &[Scope]) {
        let Some(f) = node
            .child_by_field_name("function")
            .filter(|f| f.kind() == "attribute")
        else {
            return;
        };
        let (Some(o), Some(m)) = (
            f.child_by_field_name("object"),
            f.child_by_field_name("attribute"),
        ) else {
            return;
        };
        if matches!(self.text(m), "update" | "setdefault") {
            self.opaque(o, scopes);
        }
    }
}
