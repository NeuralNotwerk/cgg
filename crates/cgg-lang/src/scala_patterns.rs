//! What a Scala pattern gives the names it binds.
//!
//! `case x: Foo` writes the type. A pattern that takes a value apart says it
//! by the value: `case (a, b)` of a `(Plan, Int)`, `case Some(x)` of an
//! `Option[Plan]`, `case h :: t` of a `List[Plan]`, where the value's type is
//! written in the file (a parameter, a `val`, a field, or the result of a
//! function of the scopes around). What `case Cast(c, _)` gives is a
//! parameter of the class `Cast`, which another file may declare: it is
//! recorded by its place ([`part_of`]) until every file is read
//! (`cgg_resolve::scala_values`).

use crate::closure_types::{CONSTRUCTOR_PATTERN, nominal};
use cgg_core::{FileFacts, ScopedType};
use std::collections::HashMap;
use tree_sitter::Node;

/// The type of a value a pattern takes apart.
#[derive(Clone, Copy)]
enum Of<'t> {
    Type(Node<'t>),
    /// The entries of a `Map[K, V]`.
    Pair(Node<'t>, Node<'t>),
    /// The elements of a collection of what the expression is.
    Each(Node<'t>),
    /// What the expression is.
    Value(Node<'t>),
}

/// What the walk of a file knows of the scopes around the node it is at: a
/// node's parent and siblings take the tree a scan each time.
#[derive(Default, Debug)]
pub struct Scopes<'t> {
    /// The nodes around, the file first.
    pub around: Vec<Node<'t>>,
    /// The declarations of each scope read, by its node and their names.
    declared: HashMap<usize, HashMap<&'t str, Vec<Declared<'t>>>>,
    /// The type parameters of the function whose result is being read.
    result_of: Option<Node<'t>>,
}

#[derive(Clone, Copy, Debug)]
struct Declared<'t> {
    start: usize,
    function: bool,
    /// A function with a list of parameters, `()` included.
    called: bool,
    /// The type written, where one is and it can be read.
    ty: Option<Node<'t>>,
    generics: Option<Node<'t>>,
}

/// Records what the patterns of `node`, a `case`, a `val` or a generator,
/// bind.
pub fn record<'t>(
    node: Node<'t>,
    src: &'t [u8],
    facts: &mut FileFacts,
    scopes: &mut Scopes<'t>,
) {
    let field = |f: &str| node.child_by_field_name(f);
    let (pattern, of, start, end) = match node.kind() {
        "case_clause" => {
            let Some(p) = field("pattern") else { return };
            (
                p,
                matched(&scopes.around, src),
                node.start_byte(),
                node.end_byte(),
            )
        }
        // `val (a, b) = pair()`.
        "val_definition" | "var_definition" => {
            let Some(p) = field("pattern").filter(|p| p.kind() != "identifier") else {
                return;
            };
            let Some(block) =
                scopes.around.last().filter(|b| b.kind() != "template_body")
            else {
                return;
            };
            let of = field("type")
                .map(Of::Type)
                .or_else(|| field("value").map(Of::Value));
            (p, of, node.end_byte(), block.end_byte())
        }
        // `for ((a, b) <- xs)`.
        "enumerator" => {
            let (Some(p), Some(value)) = (
                node.named_child(0),
                node.named_child(node.named_child_count().saturating_sub(1) as u32),
            ) else {
                return;
            };
            let mut around = scopes.around.iter().rev().take(3);
            let end = around
                .find(|p| p.kind() == "for_expression")
                .map(|f| f.end_byte());
            let Some(end) = end.filter(|_| p.id() != value.id()) else {
                return;
            };
            let drawn = node
                .children(&mut node.walk())
                .any(|c| matches!(c.kind(), "<-" | "←"));
            let of = if drawn {
                Of::Each(value)
            } else {
                Of::Value(value)
            };
            (p, Some(of), node.end_byte(), end)
        }
        _ => return,
    };
    scopes.result_of = None;
    let mut b = Binder {
        src,
        facts,
        scopes,
        start: start as u32,
        end: end as u32,
    };
    b.bind(pattern, of, 0);
}

/// What `case` clauses match: the value of a `match`, or what the method of a
/// collection hands its function (`xs.map { case (a, b) => … }`).
fn matched<'t>(scopes: &[Node<'t>], src: &[u8]) -> Option<Of<'t>> {
    let mut out = scopes.iter().rev().copied();
    out.next()?;
    let mut around = out.next()?;
    if around.kind() == "match_expression" {
        return around.child_by_field_name("value").map(Of::Value);
    }
    if around.kind() == "block" && around.named_child_count() == 1 {
        around = out.next()?;
    }
    if around.kind() != "call_expression" {
        return None;
    }
    let on = around
        .child_by_field_name("function")
        .filter(|f| f.kind() == "field_expression")?;
    let method = on.child_by_field_name("field")?.utf8_text(src).ok()?;
    matches!(
        method,
        "collect"
            | "collectFirst"
            | "count"
            | "dropWhile"
            | "exists"
            | "filter"
            | "filterNot"
            | "find"
            | "flatMap"
            | "forall"
            | "foreach"
            | "groupBy"
            | "map"
            | "maxBy"
            | "minBy"
            | "partition"
            | "sortBy"
            | "span"
            | "takeWhile"
            | "withFilter"
    )
    .then(|| on.child_by_field_name("value").map(Of::Each))
    .flatten()
}

struct Binder<'f, 't> {
    src: &'t [u8],
    facts: &'f mut FileFacts,
    scopes: &'f mut Scopes<'t>,
    start: u32,
    end: u32,
}

impl<'t> Binder<'_, 't> {
    fn text(&self, n: Node) -> &'t str {
        n.utf8_text(self.src).unwrap_or("")
    }

    fn push(&mut self, name: Node, type_name: String) {
        let name = self.text(name);
        if !name.is_empty() {
            self.facts.scoped_types.push(ScopedType {
                name: name.to_string(),
                type_name,
                start_byte: self.start,
                end_byte: self.end,
            });
        }
    }

    fn bind(&mut self, pattern: Node<'t>, of: Option<Of<'t>>, depth: usize) {
        if depth > 32 {
            return;
        }
        let of = of.and_then(|of| self.settled(of, depth == 0));
        let inner = pattern.child_by_field_name("pattern");
        match pattern.kind() {
            "typed_pattern" => {
                if let Some(name) = inner.filter(|n| n.kind() == "identifier")
                    && let Some(ty) = pattern.child_by_field_name("type")
                    && let Some(ty) = nominal("scala", self.text(ty))
                {
                    self.push(name, ty.to_string());
                }
            }
            "capture_pattern" => {
                let name = pattern.child_by_field_name("name");
                if let (Some(name), Some(p)) = (name, inner)
                    && p.kind() == "case_class_pattern"
                    && let Some(ty) = p.child_by_field_name("type")
                    && let Some(ty) = nominal("scala", self.text(ty))
                {
                    self.push(name, format!("{ty}{CONSTRUCTOR_PATTERN}"));
                }
                if let Some(p) = inner {
                    self.bind(p, of, depth + 1);
                }
            }
            // The whole value is `crate::value_copies`'s.
            "identifier" if depth > 0 || matches!(of, Some(Of::Type(_))) => {
                if let Some(Of::Type(ty)) = of
                    && variable(self.text(pattern))
                    && let Some(name) = nominal("scala", self.text(ty))
                    && !self.type_parameter(name)
                {
                    self.push(pattern, name.to_string());
                }
            }
            "tuple_pattern" => {
                let parts: Vec<Node> = children(pattern);
                let types: Vec<Of> = match of {
                    Some(Of::Type(t)) if t.kind() == "tuple_type" => {
                        children(t).into_iter().map(Of::Type).collect()
                    }
                    Some(Of::Pair(k, v)) => vec![Of::Type(k), Of::Type(v)],
                    Some(Of::Value(v)) if v.kind() == "tuple_expression" => {
                        children(v).into_iter().map(Of::Value).collect()
                    }
                    _ => Vec::new(),
                };
                for (i, p) in parts.iter().enumerate() {
                    let of = types.get(i).filter(|_| types.len() == parts.len());
                    self.bind(*p, of.copied(), depth + 1);
                }
            }
            "infix_pattern" => {
                let op = pattern.child_by_field_name("operator");
                let list = op.is_some_and(|o| self.text(o) == "::");
                let head = of.filter(|_| list).and_then(|of| self.element(of));
                for (field, of) in [("left", head), ("right", of.filter(|_| list))] {
                    if let Some(p) = pattern.child_by_field_name(field) {
                        self.bind(p, of, depth + 1);
                    }
                }
            }
            "case_class_pattern" => {
                let Some(ty) = pattern.child_by_field_name("type") else {
                    return;
                };
                let class = self.text(ty);
                let mut c = pattern.walk();
                let parts: Vec<Node> = pattern
                    .children_by_field_name("pattern", &mut c)
                    .filter(|p| p.is_named())
                    .collect();
                let sequence = COLLECTIONS.contains(&class) && class != "Option";
                let whole = parts.iter().all(|p| p.kind() != "repeat_pattern");
                for (i, p) in parts.iter().enumerate() {
                    let given = match (class, of) {
                        ("Some", Some(of)) if parts.len() == 1 => self.element(of),
                        ("Left" | "Right", Some(Of::Type(t))) => {
                            let at = usize::from(class == "Right");
                            type_arguments(t, "Either", self.src)
                                .and_then(|a| a.get(at).copied())
                                .map(Of::Type)
                        }
                        (_, Some(of)) if sequence => self.element(of),
                        _ => None,
                    };
                    if given.is_none()
                        && p.kind() == "identifier"
                        && variable(self.text(*p))
                        && whole
                        && !sequence
                        && !matches!(class, "Option" | "Some" | "Left" | "Right")
                        && let Some(class) = nominal("scala", class)
                    {
                        self.push(*p, part_of(class, i, parts.len()));
                        continue;
                    }
                    self.bind(*p, given, depth + 1);
                }
            }
            _ => {}
        }
    }

    /// `of` as a type, where the file writes it. `whole`: it is the value
    /// matched itself.
    fn settled(&mut self, of: Of<'t>, whole: bool) -> Option<Of<'t>> {
        match of {
            Of::Value(v) if v.kind() == "tuple_expression" => Some(of),
            Of::Value(v) => {
                let ty = self.scopes.written_type(v, self.src)?;
                // A name for the whole value: `crate::value_copies`.
                (!whole || !matches!(ty.kind(), "type_identifier"))
                    .then_some(Of::Type(ty))
            }
            Of::Each(v) => {
                let ty = self.scopes.written_type(v, self.src)?;
                self.element(Of::Type(ty))
            }
            of => Some(of),
        }
    }

    /// Whether `name` is a type parameter of a definition around, or of the
    /// function whose result is taken apart.
    fn type_parameter(&self, name: &str) -> bool {
        self.scopes
            .around
            .iter()
            .filter_map(|p| type_parameters(*p))
            .chain(self.scopes.result_of)
            .any(|p| words(self.text(p)).any(|w| w == name))
    }

    /// What one element of a value of the type `of` is.
    fn element(&self, of: Of<'t>) -> Option<Of<'t>> {
        let Of::Type(t) = of else { return None };
        if t.kind() != "generic_type" {
            return None;
        }
        let name = t.child_by_field_name("type")?;
        let name = self.text(name);
        let name = name.rsplit('.').next().unwrap_or(name);
        let args = children(t.child_by_field_name("type_arguments")?);
        match args.as_slice() {
            [one] if COLLECTIONS.contains(&name) => Some(Of::Type(*one)),
            [k, v] if name.ends_with("Map") => Some(Of::Pair(*k, *v)),
            _ => None,
        }
    }
}

/// Library types of one type argument that hand out what they hold.
const COLLECTIONS: &[&str] = &[
    "Array",
    "ArrayBuffer",
    "Buffer",
    "IndexedSeq",
    "Iterable",
    "IterableOnce",
    "Iterator",
    "LazyList",
    "List",
    "ListBuffer",
    "Option",
    "Queue",
    "Seq",
    "Set",
    "Some",
    "Stream",
    "Traversable",
    "TraversableOnce",
    "Vector",
];

/// The type of the variable at `place` in a pattern `class(…)` of `count`
/// parts, until the classes of the tree are read.
pub fn part_of(class: &str, place: usize, count: usize) -> String {
    format!("{class}(…{place}/{count})")
}

/// [`part_of`]'s class, place and count.
pub fn read_part(ty: &str) -> Option<(&str, usize, usize)> {
    let (class, rest) = ty.strip_suffix(')')?.split_once("(…")?;
    let (place, count) = rest.split_once('/')?;
    Some((class, place.parse().ok()?, count.parse().ok()?))
}

/// Whether a name in a pattern binds a variable rather than naming a value.
fn variable(name: &str) -> bool {
    name.starts_with(|c: char| c.is_lowercase() || c == '_') && name != "_"
}

fn children(n: Node) -> Vec<Node> {
    let mut c = n.walk();
    n.named_children(&mut c)
        .filter(|c| !c.kind().ends_with("comment"))
        .collect()
}

fn type_arguments<'t>(t: Node<'t>, of: &str, src: &[u8]) -> Option<Vec<Node<'t>>> {
    let name = t.child_by_field_name("type")?.utf8_text(src).ok()?;
    (t.kind() == "generic_type" && name == of)
        .then(|| t.child_by_field_name("type_arguments").map(children))
        .flatten()
}

/// The type parameters `def` declares.
fn type_parameters<'t>(def: Node<'t>) -> Option<Node<'t>> {
    if !matches!(
        def.kind(),
        "function_definition"
            | "function_declaration"
            | "class_definition"
            | "trait_definition"
            | "enum_definition"
    ) {
        return None;
    }
    let mut c = def.walk();
    def.named_children(&mut c)
        .find(|n| n.kind() == "type_parameters")
}

/// The names a pattern, a parameter list or an enumerator may bind.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
}

impl<'t> Scopes<'t> {
    /// The type the file writes for `value`: a name's, by its declaration in
    /// the nearest scope that has one, or a function's result.
    fn written_type(&mut self, value: Node<'t>, src: &'t [u8]) -> Option<Node<'t>> {
        let (name, called) = match value.kind() {
            "identifier" => (value, false),
            "call_expression" => (
                value
                    .child_by_field_name("function")
                    .filter(|f| f.kind() == "identifier")?,
                true,
            ),
            _ => return None,
        };
        let name = name.utf8_text(src).ok()?;
        let at = value.start_byte();
        for i in (0..self.around.len()).rev() {
            let scope = self.around[i];
            let members = scope.kind() == "template_body";
            let ordered = matches!(
                scope.kind(),
                "block" | "indented_block" | "compilation_unit" | "for_expression"
            );
            // What is bound in the pattern of the clause itself.
            if scope.kind() == "case_clause"
                && scope
                    .child_by_field_name("pattern")
                    .is_none_or(|p| p.end_byte() > at)
            {
                continue;
            }
            let declared = self
                .declared
                .entry(scope.id())
                .or_insert_with(|| declarations(scope, src));
            let Some(all) = declared.get(name) else {
                continue;
            };
            let mut seen = all.iter().filter(|d| {
                // A local function may be declared further on.
                members || d.function || !ordered || d.start < at
            });
            let Some(last) = seen.next_back() else {
                continue;
            };
            if last.called != called {
                return None;
            }
            let ty = last.ty.filter(|t| plain(*t))?;
            let same = |d: &Declared| {
                d.ty.is_some_and(|t| t.utf8_text(src) == ty.utf8_text(src))
            };
            self.result_of = last.generics;
            return (!last.function || seen.all(same)).then_some(ty);
        }
        None
    }
}

/// What `scope` declares, by name.
fn declarations<'t>(
    scope: Node<'t>,
    src: &'t [u8],
) -> HashMap<&'t str, Vec<Declared<'t>>> {
    let mut out: HashMap<&str, Vec<Declared>> = HashMap::new();
    // `function`: whether it has a list of parameters, for a function.
    let mut add =
        |name: &'t str, at: Node<'t>, function: Option<bool>, ty: Option<Node<'t>>| {
            out.entry(name).or_default().push(Declared {
                start: at.start_byte(),
                function: function.is_some(),
                called: function == Some(true),
                ty,
                generics: function.and_then(|_| type_parameters(at)),
            });
        };
    match scope.kind() {
        "function_definition" | "class_definition" => {
            let field = match scope.kind() {
                "class_definition" => "class_parameters",
                _ => "parameters",
            };
            let mut c = scope.walk();
            for list in scope.children_by_field_name(field, &mut c) {
                for p in children(list) {
                    if let Some(name) = p.child_by_field_name("name") {
                        let ty = p.child_by_field_name("type");
                        add(name.utf8_text(src).unwrap_or(""), p, None, ty);
                    }
                }
            }
        }
        // Names bound here have no written type, or one a pattern gives.
        "lambda_expression" | "case_clause" | "for_expression" => {
            let field = match scope.kind() {
                "lambda_expression" => "parameters",
                "case_clause" => "pattern",
                _ => "enumerators",
            };
            if let Some(b) = scope.child_by_field_name(field) {
                for w in words(b.utf8_text(src).unwrap_or("")) {
                    add(w, b, None, None);
                }
            }
        }
        "block" | "indented_block" | "template_body" | "compilation_unit" => {
            for d in children(scope) {
                match d.kind() {
                    "val_definition" | "var_definition" | "val_declaration"
                    | "var_declaration" => {
                        let p = d
                            .child_by_field_name("pattern")
                            .or_else(|| d.child_by_field_name("name"));
                        let Some(p) = p else { continue };
                        if p.kind() == "identifier" {
                            let ty = d.child_by_field_name("type");
                            add(p.utf8_text(src).unwrap_or(""), d, None, ty);
                        } else {
                            for w in words(p.utf8_text(src).unwrap_or("")) {
                                add(w, d, None, None);
                            }
                        }
                    }
                    "function_definition" | "function_declaration" => {
                        let Some(name) = d.child_by_field_name("name") else {
                            continue;
                        };
                        let name = name.utf8_text(src).unwrap_or("");
                        let ty = d.child_by_field_name("return_type");
                        let mut c = d.walk();
                        let takes =
                            d.named_children(&mut c).any(|p| p.kind() == "parameters");
                        add(name, d, Some(takes), ty);
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    out
}

/// Whether a type is a class's, a class's with arguments or a tuple's.
fn plain(ty: Node) -> bool {
    matches!(ty.kind(), "type_identifier" | "generic_type" | "tuple_type")
}

#[cfg(test)]
mod tests {
    use crate::LanguagePlugin;
    use std::path::Path;

    #[test]
    fn patterns_give_their_variables_types() {
        let src = "object M {\n  def f[T](xs: List[Foo], m: Map[K1, Foo], t: (T, Foo)) = {\n    \
             xs.foreach { case y: Bar => y.run() }\n    \
             xs.foreach { case Some(w) => w }\n    \
             m.map { case (k, v) => v.run() }\n    \
             t match { case (a, b) => b.run() }\n    \
             xs match { case h :: r => h.run() }\n    \
             e match { case Cast(c, _) => c.run() }\n    \
             val (t, u) = other()\n    \
             t match { case (p, q) => q.run() }\n  }\n}\n";
        let plugin = crate::plugins::scala::ScalaPlugin;
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_scala::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(src, None).unwrap();
        let facts = plugin.extract(
            &crate::ExtractCtx::plain(),
            cgg_core::ids::FileId::new(0),
            Path::new("M.scala"),
            &tree,
            src.as_bytes(),
        );
        let got: Vec<String> = facts
            .scoped_types
            .iter()
            .map(|t| format!("{} {}", t.name, t.type_name))
            .collect();
        assert_eq!(
            got,
            [
                "y Bar",
                "k K1",
                "v Foo",
                "b Foo",
                "h Foo",
                "r List",
                "c Cast(…0/2)"
            ]
        );
    }
}
