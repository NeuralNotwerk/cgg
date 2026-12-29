//! Scala plugin — callable extraction.

use super::scala_types::TypeBody;
use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::path::Path;
use tree_sitter::{Node, Tree};

/// [`cgg_core::ViewRef::kind`] of a method an `extension (x: T)` clause
/// declares: callable on a value of a type from outside the tree.
pub const EXTENSION_METHOD_KIND: &str = "scala-extension";

/// [`cgg_core::ViewRef::kind`] of a `type A = Foo[…]`: `name` is `A`, and
/// `detail` the class `Foo`, followed by ` in a.p` for one of the package
/// object `p`.
pub const TYPE_ALIAS_KIND: &str = "scala-type-alias";

/// [`cgg_core::ViewRef::kind`] of the names of the types a file writes with
/// type arguments, one a line in `detail`.
pub const GENERIC_TYPES_KIND: &str = "scala-generic-types";

#[derive(Debug)]
pub struct ScalaPlugin;

impl LanguagePlugin for ScalaPlugin {
    fn id(&self) -> &'static str {
        "scala"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".scala", ".sc"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &["scala", "scala-cli"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_scala::LANGUAGE.into()
    }
    /// The annotations of a primary constructor are blanked: the grammar
    /// reads the parameter list after one as more of its arguments
    /// (`class C @Inject() (db: Db)`), which loses the parameters, and the
    /// whole class where a second list follows.
    fn parse_source(&self, _path: &Path, source: &[u8]) -> Option<Vec<u8>> {
        let spans = constructor_annotations(source);
        if spans.is_empty() {
            return None;
        }
        let mut out = source.to_vec();
        for (from, to) in spans {
            for b in &mut out[from..to] {
                if !matches!(b, b'\n' | b'\r') {
                    *b = b' ';
                }
            }
        }
        Some(out)
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "scala");
        let mut w = ScalaWalker {
            reference_sites: ctx.reference_sites,
            bases: Vec::new(),
            source,
            facts: &mut facts,
            scope: Vec::new(),
            package: String::new(),
            value_fields: Vec::new(),
            last_call: None,
            generic_types: Default::default(),
            scopes: Default::default(),
            bodies: if tree.root_node().has_error() {
                super::scala_types::type_bodies(source)
            } else {
                Vec::new()
            },
            recovered: Vec::new(),
        };
        w.walk(tree.root_node());
        w.record_recovered_fields();
        if !w.generic_types.is_empty() {
            let names: Vec<&str> = w.generic_types.iter().copied().collect();
            let detail = names.join("\n");
            w.facts.view_refs.push(cgg_core::ViewRef {
                kind: GENERIC_TYPES_KIND.into(),
                detail,
                ..Default::default()
            });
        }
        // A case class's `copy`/`apply`/…: call targets the source never
        // writes.
        super::generated::scala(tree.root_node(), source, &mut facts);
        // `val`/`var`/`lazy val` members and class parameters are data: a
        // bare name of one is that field, never a function value.
        if ctx.reference_sites {
            let mut members: Vec<String> = facts
                .class_fields
                .iter()
                .map(|f| f.field_name.clone())
                .collect();
            members.sort_unstable();
            members.dedup();
            facts.data_members = members;
        }
        facts
    }
}

struct ScalaWalker<'a> {
    /// Record method values as value references; see
    /// `crate::ExtractCtx::reference_sites`.
    reference_sites: bool,
    source: &'a [u8],
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// Supertypes of the enclosing class, innermost last.
    ///
    /// Recorded from 0.6.8. Without it every `base_types` rule for this
    /// language was inert — the contract is identical to Java's and
    /// matched nothing.
    bases: Vec<Vec<String>>,
    /// The package in effect (`package a.b` clauses, chained or block).
    package: String,
    /// Members with no written type and what their value makes them: class
    /// path, name, type (`super::field_value_type`).
    value_fields: Vec<(String, String, String)>,
    /// The last call the innermost method, class or object being walked
    /// makes outside the declarations nested in it.
    last_call: Option<u32>,
    /// The scopes around the node being walked.
    scopes: crate::scala_patterns::Scopes<'a>,
    /// The names of the types written with type arguments.
    generic_types: std::collections::BTreeSet<&'a str>,
    /// In a file whose tree has errors, its types as the text delimits
    /// them ([`super::scala_types`]).
    bodies: Vec<TypeBody>,
    /// The types of `bodies` the tree broke apart, by index, with their
    /// path (`A::B`).
    recovered: Vec<(usize, String)>,
}

impl<'a> ScalaWalker<'a> {
    /// The text of `n`; a name in backquotes it does not need is that name
    /// (see [`unquoted`]).
    fn text(&self, n: Node) -> &str {
        let t = n.utf8_text(self.source).unwrap_or("");
        t.strip_prefix('`')
            .and_then(|q| q.strip_suffix('`'))
            .filter(|q| is_plain_name(q))
            .unwrap_or(t)
    }
    /// The typed members (`val realm: Svc`, `class A(realm: Svc)`) of the
    /// class `node` (`ClassFieldDecl`s recorded since `first_field`), as
    /// `this.<field>` local types of each of its own methods (see
    /// `super::record_member_fields`). A bare `realm` in a method reaches
    /// the member where no local or parameter of the name is in scope.
    fn record_member_fields(&mut self, node: Node, first_def: usize, first_field: usize) {
        let owner = self.scope.join("::");
        // A header the tree cut off from its body: with the recovered type.
        if self.recovered.iter().any(|(_, path)| *path == owner) {
            return;
        }
        let header_end = node
            .child_by_field_name("body")
            .map_or(node.end_byte(), |b| b.start_byte());
        self.record_fields_of(
            &owner,
            node.start_byte(),
            header_end,
            first_def,
            first_field,
        );
    }

    fn record_recovered_fields(&mut self) {
        for (at, owner) in std::mem::take(&mut self.recovered) {
            let (start, open) = (self.bodies[at].start, self.bodies[at].open);
            self.record_fields_of(&owner, start, open, 0, 0);
        }
    }

    /// The types around `node` its place in the tree does not show, where
    /// the tree broke them apart: entered as [`Self::walk`] enters a type.
    /// Returns how many, for the caller to leave.
    fn enter_recovered(&mut self, node: Node) -> usize {
        let at = node.start_byte();
        let around: Vec<usize> = (0..self.bodies.len())
            .filter(|&i| self.bodies[i].start < at && at < self.bodies[i].end)
            .collect();
        let known = self.scope.len();
        if around.len() <= known
            || !around
                .iter()
                .zip(&self.scope)
                .all(|(&i, s)| self.bodies[i].name == *s)
        {
            return 0;
        }
        for &i in &around[known..] {
            let TypeBody {
                name,
                kind,
                start,
                open,
                end,
            } = &self.bodies[i];
            let header = String::from_utf8_lossy(&self.source[*start..*open]);
            let bases = header
                .split_once(" extends ")
                .or_else(|| header.split_once("\nextends "))
                .map(|(_, b)| super::attrs::base_types_in(b))
                .unwrap_or_default();
            let (name, kind) = (name.clone(), *kind);
            let (start, end) = (*start as u32, *end as u32);
            self.scope.push(name);
            self.bases.push(bases.clone());
            let owner = self.scope.join("::");
            if self.recovered.iter().any(|(r, _)| *r == i) {
                continue;
            }
            self.recovered.push((i, owner));
            let path = self.scope.join(".");
            // The header may have been read, without its body.
            let read = self.facts.type_spans.iter_mut().find(|t| {
                t.name == path
                    && t.kind == kind
                    && t.start_byte <= start
                    && start < t.end_byte
            });
            match read {
                Some(t) => t.end_byte = t.end_byte.max(end),
                None => self.facts.type_spans.push(cgg_core::TypeSpan {
                    name: path,
                    start_byte: start,
                    end_byte: end,
                    kind: kind.to_string(),
                    bases,
                    package: self.package.clone(),
                    ..Default::default()
                }),
            }
        }
        around.len() - known
    }

    /// See [`Self::record_member_fields`]; the header is given by its range.
    fn record_fields_of(
        &mut self,
        owner: &str,
        header_start: usize,
        header_end: usize,
        first_def: usize,
        first_field: usize,
    ) {
        let header =
            std::str::from_utf8(&self.source[header_start..header_end]).unwrap_or("");
        let params = super::header_type_params(header);
        let fields: Vec<(String, String)> = self.facts.class_fields[first_field..]
            .iter()
            .filter(|f| f.class_qn == owner)
            .filter_map(|f| {
                super::field_type("scala", &f.type_name, &params)
                    .map(|t| (f.field_name.clone(), t))
            })
            .chain(
                self.value_fields
                    .iter()
                    .filter(|(class, _, _)| class == owner)
                    .map(|(_, name, ty)| (name.clone(), ty.clone())),
            )
            .collect();
        super::record_member_fields(
            self.facts,
            self.source,
            first_def,
            owner,
            "::",
            "this.",
            &fields,
        );
    }

    /// `val Red = Value("red")` of an `object … extends Enumeration`: the
    /// `Value` is that library class's, not one of the tree's.
    fn enumeration_value(&self, ty: &str) -> bool {
        let bases = self.bases.last().into_iter().flatten();
        ty.split(['.', '(']).next() == Some("Value")
            && bases
                .map(String::as_str)
                .any(|b| b.ends_with("Enumeration"))
    }

    fn qn(&self, simple: &str) -> String {
        if self.scope.is_empty() {
            simple.to_string()
        } else {
            format!("{}::{simple}", self.scope.join("::"))
        }
    }

    fn walk(&mut self, node: Node<'a>) {
        let entered = if self.bodies.is_empty() || !declares(node.kind()) {
            0
        } else {
            self.enter_recovered(node)
        };
        if matches!(
            node.kind(),
            "function_definition"
                | "class_definition"
                | "object_definition"
                | "trait_definition"
        ) {
            let outer = self.last_call.take();
            self.walk_node(node);
            self.last_call = outer;
        } else {
            self.walk_node(node);
        }
        self.scope.truncate(self.scope.len() - entered);
        self.bases.truncate(self.bases.len() - entered);
    }

    fn walk_node(&mut self, node: Node<'a>) {
        crate::closure_types::record("scala", node, self.source, self.facts);
        crate::scala_patterns::record(node, self.source, self.facts, &mut self.scopes);
        match node.kind() {
            "generic_type" => {
                if let Some(name) = node
                    .child_by_field_name("type")
                    .and_then(|t| t.utf8_text(self.source).ok())
                {
                    self.generic_types
                        .insert(name.rsplit('.').next().unwrap_or(name));
                }
            }
            "type_definition" => {
                if let (Some(name), Some(ty)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("type"),
                ) && let Some(ty) =
                    crate::closure_types::nominal("scala", self.text(ty))
                {
                    let object = std::iter::successors(node.parent(), |p| p.parent())
                        .take(2)
                        .find(|p| p.kind() == "package_object")
                        .and_then(|p| p.child_by_field_name("name"));
                    let place = object.map_or(String::new(), |o| {
                        let dot = if self.package.is_empty() { "" } else { "." };
                        format!(" in {}{dot}{}", self.package, self.text(o))
                    });
                    let alias = cgg_core::ViewRef {
                        kind: TYPE_ALIAS_KIND.into(),
                        name: self.text(name).to_string(),
                        site_line: node.start_position().row as u32 + 1,
                        site_byte: node.start_byte() as u32,
                        detail: format!("{ty}{place}"),
                    };
                    self.facts.view_refs.push(alias);
                }
            }
            "package_clause" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.joined_text(n))
                    .unwrap_or_default();
                let joined = if self.package.is_empty() {
                    name
                } else {
                    format!("{}.{name}", self.package)
                };
                match node.child_by_field_name("body") {
                    // `package a { … }`: in effect inside the block only.
                    Some(_) => {
                        let outer = std::mem::replace(&mut self.package, joined);
                        self.walk_children(node);
                        self.package = outer;
                    }
                    // `package a.b` then `package c`: the rest of the file.
                    None => {
                        self.facts.imports.push(ImportRecord {
                            scope: None,
                            kind: "scala-package".into(),
                            path: joined.clone(),
                            alias: String::new(),
                            site_line: (node.start_position().row as u32) + 1,
                            site_byte: node.start_byte() as u32,
                        });
                        self.package = joined;
                    }
                }
                return;
            }
            "infix_expression" => self.record_mixed_in_body(node),
            // `new T { … }`: an anonymous class extending `T`; its members
            // see `T`'s (WS14b).
            "instance_expression" => {
                self.record_construction(node);
                let mut c = node.walk();
                let body = node.children(&mut c).find(|n| n.kind() == "template_body");
                if let Some(body) = body {
                    let mut c = node.walk();
                    let bases: Vec<String> = node
                        .named_children(&mut c)
                        .filter(|n| {
                            n.kind() != "template_body" && n.kind() != "arguments"
                        })
                        .map(|n| self.text(n).to_string())
                        .collect();
                    let types = bases.iter().flat_map(|b| super::attrs::base_types_in(b));
                    super::record_anonymous_body(self.facts, body, types.collect());
                    crate::member_values::record(
                        "scala",
                        node,
                        self.source,
                        format!("new@{}", node.start_byte()),
                        &bases,
                        self.facts,
                    );
                    self.facts.type_spans.push(cgg_core::TypeSpan {
                        name: String::new(),
                        start_byte: node.start_byte() as u32,
                        end_byte: node.end_byte() as u32,
                        kind: "anon".into(),
                        bases,
                        package: self.package.clone(),
                        ..Default::default()
                    });
                }
                self.walk_children(node);
                return;
            }
            "class_definition" | "object_definition" | "trait_definition" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                let class_bases =
                    super::attrs::base_types_with_ctor_args(node, self.source);
                if !name.is_empty() {
                    // The type by its path in the package (`Outer.Inner`),
                    // with its kind and bases, so a member lookup can walk
                    // the bases the declaring file's imports name (WS14b).
                    let mut path = self.scope.join(".");
                    if !path.is_empty() {
                        path.push('.');
                    }
                    path.push_str(&name);
                    // A class does not see its companion's members.
                    let companion = if node.kind() == "object_definition" {
                        "$"
                    } else {
                        ""
                    };
                    let self_types = self_type_names(node, self.source);
                    crate::member_values::record(
                        "scala",
                        node,
                        self.source,
                        format!("{path}{companion}"),
                        &[class_bases.as_slice(), &self_types].concat(),
                        self.facts,
                    );
                    self.facts.type_spans.push(cgg_core::TypeSpan {
                        name: path,
                        start_byte: node.start_byte() as u32,
                        end_byte: node.end_byte() as u32,
                        kind: node.kind().trim_end_matches("_definition").to_string(),
                        bases: class_bases.clone(),
                        package: self.package.clone(),
                        self_types,
                        ..Default::default()
                    });
                }
                if !name.is_empty() {
                    self.scope.push(name);
                    self.bases.push(class_bases.clone());
                    let first_def = self.facts.definitions.len();
                    let first_field = self.facts.class_fields.len();
                    if node.kind() == "class_definition" {
                        self.record_primary_constructor(node);
                    }
                    self.walk_children(node);
                    self.record_body_code(node, first_def);
                    self.record_member_fields(node, first_def, first_field);
                    self.bases.pop();
                    self.scope.pop();
                } else {
                    self.bases.push(class_bases.clone());
                    self.walk_children(node);
                    self.bases.pop();
                }
                return;
            }
            "function_definition" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if let Some(ext) = std::iter::successors(node.parent(), |p| p.parent())
                    .take(2)
                    .find(|p| p.kind() == "extension_definition")
                {
                    // `[T](x: T)`: whose member it is, for `LibIndex`.
                    let mut c = ext.walk();
                    let header: String = ext
                        .children(&mut c)
                        .filter(|n| matches!(n.kind(), "type_parameters" | "parameters"))
                        .map(|n| self.text(n))
                        .collect();
                    self.facts.view_refs.push(cgg_core::ViewRef {
                        kind: EXTENSION_METHOD_KIND.into(),
                        name: name.clone(),
                        site_line: node.start_position().row as u32 + 1,
                        site_byte: node.start_byte() as u32,
                        detail: header,
                    });
                }
                // `def this(…) = …`: an auxiliary constructor, named after
                // its class as the primary one is.
                match self.scope.last() {
                    Some(class) if name == "this" => {
                        let class = class.clone();
                        self.record_def(&class, node, DefVariant::Constructor);
                    }
                    _ if !name.is_empty() => {
                        self.record_def(&name, node, DefVariant::FreeFunction);
                        if let Some(block) = super::nested_in_function(
                            node,
                            &["function_definition"],
                            &["template_body"],
                        )
                        .or_else(|| body_block(node))
                            && let Some(d) = self.facts.definitions.last_mut()
                        {
                            super::mark_nested(d, block);
                        }
                    }
                    _ => {}
                }
                self.walk_children(node);
                return;
            }
            // `def area: Double` with no body: an abstract member of a
            // trait or abstract class. Recorded so a call typed to the
            // trait binds to the declaration its implementations are
            // dispatched from; tagged `abstract` so duck-typed fan-out
            // prefers an implementation when one survives.
            "function_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if !name.is_empty() && !self.scope.is_empty() {
                    self.record_def(&name, node, DefVariant::TraitMethod);
                    if let Some(d) = self.facts.definitions.last_mut() {
                        d.attributes.push("abstract".to_string());
                    }
                }
                return;
            }
            "import_declaration" => {
                self.record_import(node);
                self.walk_children(node);
                return;
            }
            // A member value of a class, trait or object (`val io = …` in
            // its body, `class A(val io: B)`): in scope throughout the
            // type, where it shadows a package of the same name. Recorded
            // so a receiver headed by it is never read as that package.
            "val_definition" | "var_definition" | "val_declaration"
            | "var_declaration" | "class_parameter"
                if !self.scope.is_empty()
                    && node.parent().is_some_and(|p| {
                        matches!(p.kind(), "template_body" | "class_parameters")
                            || (p.is_error() && !self.bodies.is_empty())
                    }) =>
            {
                let name = node
                    .child_by_field_name("pattern")
                    .or_else(|| node.child_by_field_name("name"))
                    .filter(|n| n.kind() == "identifier")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if !name.is_empty() {
                    if node.child_by_field_name("type").is_none()
                        && let Some(v) = node.child_by_field_name("value")
                        && let Some(ty) = super::field_value_type("scala", v, self.source)
                        && !self.enumeration_value(&ty)
                    {
                        self.value_fields
                            .push((self.scope.join("::"), name.clone(), ty));
                    }
                    self.facts.class_fields.push(cgg_core::ClassFieldDecl {
                        class_qn: self.scope.join("::"),
                        field_name: name,
                        type_name: node
                            .child_by_field_name("type")
                            .map(|t| self.text(t).to_string())
                            .unwrap_or_default(),
                        line: (node.start_position().row as u32) + 1,
                    });
                }
                self.walk_children(node);
                return;
            }
            // `val x = new Db()`, `val x: Db = …` in a function.
            "val_definition" | "var_definition" => {
                let name = node
                    .child_by_field_name("pattern")
                    .filter(|n| n.kind() == "identifier");
                let ty = match node.child_by_field_name("type") {
                    Some(t) => super::field_type("scala", self.text(t), &[]),
                    None => node.child_by_field_name("value").and_then(|v| {
                        crate::receiver::value_type("scala", v, self.source)
                    }),
                };
                if let (Some(name), Some(type_name)) = (name, ty) {
                    let var_name = self.text(name).to_string();
                    self.facts.local_types.push(cgg_core::LocalType {
                        var_name,
                        type_name,
                        scope_byte: node.start_byte() as u32,
                        type_module: String::new(),
                    });
                }
                self.walk_children(node);
                return;
            }
            "call_expression" => {
                self.record_call(node);
                self.walk_children(node);
                return;
            }
            // `case UserVar(id)`, `case a -> b`, `val Pair(x, y) = p`.
            "case_class_pattern" | "infix_pattern" => {
                self.record_extractor(node);
                self.walk_children(node);
                return;
            }
            // `b.size`, a bare `helper`: a member named with no argument
            // list is a value read or a call to a parameterless `def`.
            // Recorded as a paren-less site; the resolver keeps it only
            // when such a `def` exists by that name.
            "identifier" | "field_expression" if paren_less_position(node) => {
                self.record_paren_less(node);
                self.walk_children(node);
                return;
            }
            // `handle _`, `obj.m _`: an explicit method value (a
            // `method_value`, or a postfix `_` in older grammars).
            "method_value" | "postfix_expression"
                if self.reference_sites && is_method_value(node, self.source) =>
            {
                if let Some(target) = node.named_child(0) {
                    self.record_method_value(target);
                }
                // The target's receiver may hold calls of its own
                // (`Predicate.create(c).eval _`).
                self.walk_children(node);
                return;
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// A receiver as the resolver reads it: its text with whitespace
    /// removed, except that a construction without a body (`new
    /// Auction(…)`, `new Box[Int]()`) is the type it constructs.
    fn receiver_text(&self, v: Node) -> String {
        if v.kind() == "instance_expression"
            && !v
                .named_children(&mut v.walk())
                .any(|c| c.kind() == "template_body")
            && let Some(ty) = v.named_children(&mut v.walk()).find(|c| {
                matches!(
                    c.kind(),
                    "type_identifier" | "generic_type" | "stable_type_identifier"
                )
            })
        {
            let ty = if ty.kind() == "generic_type" {
                ty.child_by_field_name("type").unwrap_or(ty)
            } else {
                ty
            };
            return self.joined_text(ty);
        }
        self.joined_text(v)
    }

    /// `new A(x) with B { … }`: the grammar reads the reserved word `with`
    /// as an infix operator and the last trait's body as a block argument.
    /// The block's definitions are the members of an anonymous class of
    /// every type written.
    fn record_mixed_in_body(&mut self, node: Node) {
        let is_with = |n: Node| {
            n.child_by_field_name("operator")
                .is_some_and(|o| self.text(o) == "with")
        };
        let Some(last) = node.child_by_field_name("right") else {
            return;
        };
        if last.kind() != "call_expression" || !is_with(node) {
            return;
        }
        let Some(body) = last
            .child_by_field_name("arguments")
            .filter(|a| a.kind() == "block")
        else {
            return;
        };
        let mut written: Vec<Node> =
            last.child_by_field_name("function").into_iter().collect();
        let mut left = node.child_by_field_name("left");
        while let Some(l) = left.filter(|l| l.kind() == "infix_expression") {
            if !is_with(l) {
                return;
            }
            written.extend(l.child_by_field_name("right"));
            left = l.child_by_field_name("left");
        }
        let Some(made) = left.filter(|l| l.kind() == "instance_expression") else {
            return;
        };
        written.extend(
            made.named_children(&mut made.walk())
                .filter(|n| n.kind() != "arguments"),
        );
        let bases = written
            .iter()
            .rev()
            .flat_map(|n| super::attrs::base_types_in(self.text(*n)))
            .collect();
        super::record_anonymous_body(self.facts, body, bases);
    }

    /// The text of `n` with no whitespace in it.
    fn joined_text(&self, n: Node) -> String {
        let t: String = self.text(n).split_whitespace().collect();
        unquoted(&t)
    }

    /// A receiver read through its shape (`crate::receiver`): `(f)` is
    /// `f`, `new Foo(…)`, `Foo(…)` and `o.asInstanceOf[Foo]` are a `Foo`
    /// (flagged as a type). An anonymous class (`new Foo { … }`) keeps
    /// its text: its members are its own body's.
    fn shaped_receiver(&self, v: Node) -> (String, bool) {
        let p = crate::receiver::peel("scala", v, self.source);
        let anonymous = p.node.kind() == "instance_expression"
            && p.node
                .named_children(&mut p.node.walk())
                .any(|c| c.kind() == "template_body");
        match p.ty {
            Some(t) if !anonymous => {
                let t: String = t.split_whitespace().collect();
                (unquoted(&t), true)
            }
            _ => (self.receiver_text(p.node), false),
        }
    }

    /// The `unapply` a pattern runs, through the object it names: a site
    /// [`is_extractor_site`] tells apart, kept only where the tree writes
    /// such an extractor (a case class's is the compiler's).
    fn record_extractor(&mut self, pattern: Node) {
        let of = match pattern.kind() {
            "case_class_pattern" => pattern
                .child_by_field_name("type")
                .or_else(|| pattern.named_child(0).filter(|n| n.kind() != "arguments")),
            _ => pattern
                .child_by_field_name("operator")
                .or_else(|| pattern.named_child(1)),
        };
        let Some(of) = of else { return };
        let of = if of.kind() == "generic_type" {
            of.child_by_field_name("type").unwrap_or(of)
        } else {
            of
        };
        let receiver_hint = self.joined_text(of);
        if receiver_hint.is_empty() {
            return;
        }
        self.facts.references.push(RefRecord {
            name: "unapply".into(),
            receiver_hint,
            site_line: (of.start_position().row as u32) + 1,
            site_byte: of.start_byte() as u32,
            paren_less: true,
            arity: Some(1),
            ..Default::default()
        });
    }

    fn record_paren_less(&mut self, node: Node) {
        let (name, receiver) = match node.kind() {
            "field_expression" => {
                let Some(field) = node.child_by_field_name("field") else {
                    return;
                };
                let recv = node
                    .child_by_field_name("value")
                    .map(|v| self.shaped_receiver(v))
                    .unwrap_or_default();
                (self.text(field).to_string(), recv)
            }
            _ => (self.text(node).to_string(), (String::new(), false)),
        };
        let (receiver, typed_receiver) = receiver;
        if name.is_empty() || matches!(name.as_str(), "this" | "super" | "_") {
            return;
        }
        // A name in a value position may also be an eta-expanded method
        // (`xs.map(parse)`, `val g = f andThen h`): recorded as a value
        // reference beside the paren-less site, which `prune_paren_less`
        // keeps instead only when a parameterless `def` of the name
        // exists — then the site is that call, not a value.
        if self.reference_sites && value_position(node) {
            self.facts.references.push(RefRecord {
                name: name.clone(),
                receiver_hint: receiver.clone(),
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
                typed_receiver,
                value_ref: true,
                ..Default::default()
            });
        }
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: receiver,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            paren_less: true,
            typed_receiver,
            ..Default::default()
        });
    }

    /// `f _` / `obj.m _`: the method named, through its receiver.
    fn record_method_value(&mut self, target: Node) {
        let (name, (receiver, typed_receiver)) = match target.kind() {
            "identifier" => (self.text(target).to_string(), (String::new(), false)),
            "field_expression" => {
                let Some(field) = target.child_by_field_name("field") else {
                    return;
                };
                let recv = target
                    .child_by_field_name("value")
                    .map(|v| self.shaped_receiver(v))
                    .unwrap_or_default();
                (self.text(field).to_string(), recv)
            }
            _ => return,
        };
        if name.is_empty() {
            return;
        }
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: receiver,
            site_line: (target.start_position().row as u32) + 1,
            site_byte: target.start_byte() as u32,
            typed_receiver,
            value_ref: true,
            ..Default::default()
        });
    }

    fn walk_children(&mut self, node: Node<'a>) {
        self.scopes.around.push(node);
        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                self.walk(c.node());
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
        self.scopes.around.pop();
    }

    fn record_def(&mut self, name: &str, node: Node, variant: DefVariant) {
        let qn = self.qn(name);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        let bases = self.bases.last().cloned().unwrap_or_default();
        let declared_return = match node.child_by_field_name("return_type") {
            Some(t) => self.text(t).to_string(),
            None => node
                .child_by_field_name("body")
                .and_then(|b| crate::receiver::constructed_type("scala", b, self.source))
                .unwrap_or_default(),
        };
        // A comment among the annotations may write parentheses, which are
        // no parameter list.
        let mut c = node.walk();
        let commented = node
            .children(&mut c)
            .take_while(|k| k.kind() != "identifier")
            .any(|k| k.kind().ends_with("comment"));
        let declared_signature = node
            .child_by_field_name("name")
            .filter(|_| commented)
            .and_then(|n| {
                self.source
                    .get(n.start_byte()..node.end_byte())
                    .and_then(|b| std::str::from_utf8(b).ok())
            })
            .map(super::extract_signature)
            .unwrap_or_default();
        self.facts.definitions.push(DefRecord {
            base_types: bases,
            declared_return,
            declared_signature,
            simple_name: name.to_string(),
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            // Annotations are `@FunctionName("X")` here exactly as in
            // Java, and the shared collector reads them the same way.
            // Recorded from 0.6.8; before that no attribute rule could
            // match this language at all.
            attributes: super::attrs::with_override_marker(
                node,
                super::attrs::collect_with_preceding(node, self.source),
            ),
            has_body: variant != DefVariant::Constructor
                && node.kind() == "function_definition",
            ..Default::default()
        });
    }

    fn record_import(&mut self, node: Node) {
        // An import in a block or a class, object or trait body is in
        // scope there only; one at the top of the file (or of a
        // `package p` clause) is the whole file's.
        let scope = super::import_scope(
            node,
            &[
                "block",
                "indented_block",
                "template_body",
                "with_template_body",
            ],
        );
        // A body the tree closes early goes on to its brace.
        let scope = scope.map(|(from, to)| {
            let body = self.bodies.iter().find(|b| b.open as u32 == from);
            (from, body.map_or(to, |b| to.max(b.end as u32)))
        });
        // tree-sitter-scala flattens the import: `import a.b.{X,Y}` =>
        // `import` `a` `.` `b` `.` `namespace_selectors{X,Y}`, so its names
        // are read from its text, one record each.
        let raw = self.text(node);
        let lead = raw.find("import").map_or(0, |i| i + "import".len());
        let records: Vec<ImportRecord> = imported_names(&raw[lead..])
            .into_iter()
            .map(|(at, path, alias)| {
                let at = lead + at;
                ImportRecord {
                    scope,
                    kind: "import".into(),
                    path: unquoted(&path),
                    alias: unquoted(&alias),
                    site_line: (node.start_position().row
                        + raw[..at].matches('\n').count())
                        as u32
                        + 1,
                    site_byte: (node.start_byte() + at) as u32,
                }
            })
            .collect();
        self.facts.imports.extend(records);
    }

    fn record_call(&mut self, node: Node) {
        self.last_call = self.last_call.max(Some(node.start_byte() as u32));
        let Some(mut function) = node.child_by_field_name("function") else {
            return;
        };
        // `f[Int]()`, `b.m[Int]()`: explicit type arguments wrap the
        // callee in a `generic_function`; the call is of what it wraps.
        if function.kind() == "generic_function" {
            let Some(inner) = function.child_by_field_name("function") else {
                return;
            };
            function = inner;
        }
        // `f(1)(2)`: one curried call, recorded at the application naming
        // it (the walk reaches it below); the outer one names nothing.
        if function.kind() == "call_expression" {
            return;
        }
        // `b.m()`, `this.m()`, `a.b.m()`: the member is the field, the
        // receiver everything before it — never the whole dotted text as
        // one name.
        if function.kind() == "field_expression"
            && let Some(field) = function.child_by_field_name("field")
        {
            let name = self.text(field).to_string();
            let (receiver, typed_receiver) = function
                .child_by_field_name("value")
                .map(|v| self.shaped_receiver(v))
                .unwrap_or_default();
            if !name.is_empty() {
                self.facts.references.push(RefRecord {
                    name,
                    receiver_hint: receiver,
                    site_line: (node.start_position().row as u32) + 1,
                    site_byte: node.start_byte() as u32,
                    typed_receiver,
                    arity: self.call_arity(node),
                    ..Default::default()
                });
            }
            return;
        }
        let func = self.text(function).to_string();
        if func.is_empty() {
            return;
        }
        // `this(…)` in an auxiliary constructor delegates to a constructor
        // of the enclosing class (the primary one, or another `def this`
        // the arguments select): a construction of that class, never a
        // by-name match of the `this` members (WS14b).
        // It is never the constructor it is written in.
        let mut not_def = None;
        let func = if func == "this" {
            match self.scope.last() {
                Some(class) => {
                    not_def = std::iter::successors(node.parent(), |n| n.parent())
                        .find(|n| n.kind() == "function_definition")
                        .map(|d| d.start_byte() as u32);
                    class.clone()
                }
                None => return,
            }
        } else {
            func
        };

        self.facts.references.push(RefRecord {
            name: func,
            receiver_hint: String::new(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            arity: self.call_arity(node),
            not_def,
            ..Default::default()
        });
    }

    /// `class Box(x: Int) extends Base(x)`: the primary constructor,
    /// named after the class and spanning its header — the parameters
    /// and the base-constructor arguments it evaluates — but not the
    /// body, whose members are callables of their own. A class written
    /// without a parameter list has none. `Base(x)` in the header is the
    /// `super` call it makes, resolved through the base chain.
    fn record_primary_constructor(&mut self, class: Node) {
        let Some(params) = class.child_by_field_name("class_parameters") else {
            return;
        };
        let Some(name) = self.scope.last().cloned() else {
            return;
        };
        let extend = class.child_by_field_name("extend");
        let end =
            extend.map_or(params.end_byte(), |e| e.end_byte().max(params.end_byte()));
        let header = &self.source[class.start_byte()..end];
        let header = std::str::from_utf8(header).unwrap_or("");
        let bases = self.bases.last().cloned().unwrap_or_default();
        let mut attributes = super::attrs::collect_with_preceding(class, self.source);
        // The constructor's own, which the parsed copy leaves blank.
        let written = &self.source[class.start_byte()..=params.start_byte()];
        for (from, to) in constructor_annotations(written) {
            let own = String::from_utf8_lossy(&written[from..to]).into_owned();
            if !attributes.contains(&own) {
                attributes.push(own);
            }
        }
        self.facts.definitions.push(DefRecord {
            base_types: bases,
            simple_name: name.clone(),
            qualified_name: self.qn(&name),
            variant: DefVariant::Constructor,
            start_line: (class.start_position().row as u32) + 1,
            end_line: (extend.unwrap_or(params).end_position().row as u32) + 1,
            start_byte: class.start_byte() as u32,
            end_byte: end as u32,
            signature_hint: super::extract_signature(header),
            visibility: String::new(),
            attributes,
            ..Default::default()
        });
        // `extends Base(x)`: the base constructor the arguments select.
        let Some(extend) = extend else { return };
        let mut c = extend.walk();
        let kids: Vec<Node> = extend.named_children(&mut c).collect();
        let Some(args_at) = kids.iter().position(|k| k.kind() == "arguments") else {
            return;
        };
        let Some(ty) = kids[..args_at].last() else {
            return;
        };
        let ty = if ty.kind() == "generic_type" {
            ty.child_by_field_name("type").unwrap_or(*ty)
        } else {
            *ty
        };
        let base = crate::receiver::type_simple_name(self.text(ty)).to_string();
        if base.is_empty() {
            return;
        }
        self.facts.references.push(RefRecord {
            name: base,
            receiver_hint: "super".to_string(),
            site_line: (ty.start_position().row as u32) + 1,
            site_byte: ty.start_byte() as u32,
            arity: Some(super::arg_count(kids[args_at])),
            not_def: Some(class.start_byte() as u32),
            ..Default::default()
        });
    }

    /// The code a type's body runs, its member values and statements: an
    /// object's `<clinit>`, as the JVM and the Kotlin plugin name it, and a
    /// class's or trait's constructor. Either spans the whole type, and is
    /// recorded only where that code makes a call; the constructor of a
    /// class with a parameter list is there already, spanning its header.
    fn record_body_code(&mut self, node: Node, first_def: usize) {
        let body = node
            .child_by_field_name("body")
            .map_or(node.end_byte(), |b| b.start_byte());
        let Some(last_call) = self.last_call else {
            return;
        };
        let end = (node.end_byte() as u32, (node.end_position().row as u32) + 1);
        if node.child_by_field_name("class_parameters").is_some()
            && let Some(d) = self.facts.definitions.get_mut(first_def)
        {
            if last_call >= body as u32 {
                (d.end_byte, d.end_line) = end;
                d.has_body = true;
            }
            return;
        }
        let name = match (node.kind(), self.scope.last()) {
            ("object_definition", _) => cgg_core::STATIC_INITIALIZER_NAME.to_string(),
            (_, Some(class)) => class.clone(),
            _ => return,
        };
        // `class Box @Inject() (x: Int)`: the grammar reads the parameters
        // as a second argument list of the annotation, which is no part of
        // the signature.
        let class_name = node.child_by_field_name("name");
        let written = class_name.map_or(node.start_byte(), |n| n.end_byte());
        let mut c = node.walk();
        let params = node
            .named_children(&mut c)
            .filter(|n| n.kind() == "annotation" && n.start_byte() >= written)
            .map(|n| {
                let mut c = n.walk();
                let lists = n
                    .named_children(&mut c)
                    .filter(|a| a.kind() == "arguments")
                    .collect::<Vec<_>>();
                match lists.as_slice() {
                    [_, .., last] => last.start_byte(),
                    _ => n.end_byte(),
                }
            })
            .last()
            .unwrap_or(written);
        let part = |from: usize, to: usize| {
            std::str::from_utf8(&self.source[from..to]).unwrap_or("")
        };
        let header = format!(
            "{} {}",
            part(node.start_byte(), written),
            part(params, body.max(params)).trim_start()
        );
        self.facts.definitions.push(DefRecord {
            base_types: self.bases.last().cloned().unwrap_or_default(),
            qualified_name: self.qn(&name),
            simple_name: name,
            variant: DefVariant::Constructor,
            start_line: (node.start_position().row as u32) + 1,
            end_line: end.1,
            start_byte: node.start_byte() as u32,
            end_byte: end.0,
            signature_hint: super::extract_signature(&header),
            attributes: super::attrs::collect_with_preceding(node, self.source),
            has_body: true,
            ..Default::default()
        });
    }

    /// `new Box(1)` / `new Box[Int]()` / `new Base(3) { … }`: a call of
    /// the constructed type's constructor, named after the type and looked
    /// up on it as a construction receiver is. An anonymous class body
    /// runs its base's constructor first.
    fn record_construction(&mut self, node: Node) {
        self.last_call = self.last_call.max(Some(node.start_byte() as u32));
        let mut c = node.walk();
        let Some(ty) = node.named_children(&mut c).find(|c| {
            matches!(
                c.kind(),
                "type_identifier" | "generic_type" | "stable_type_identifier"
            )
        }) else {
            return;
        };
        let ty = if ty.kind() == "generic_type" {
            ty.child_by_field_name("type").unwrap_or(ty)
        } else {
            ty
        };
        let path = self.joined_text(ty);
        let name = crate::receiver::type_simple_name(&path).to_string();
        if name.is_empty() {
            return;
        }
        let mut c = node.walk();
        let arity = node
            .named_children(&mut c)
            .find(|c| c.kind() == "arguments")
            .map(super::arg_count);
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: path,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            typed_receiver: true,
            arity,
            ..Default::default()
        });
    }

    /// The argument count of a call written with a parenthesised list
    /// (`f(a, b)`); a block argument (`f { … }`) is left unknown.
    fn call_arity(&self, node: Node) -> Option<u32> {
        node.child_by_field_name("arguments")
            .filter(|a| a.kind() == "arguments")
            .map(super::arg_count)
    }
}

/// The block a `def` sits in when that is part of a class body and of no
/// function (`"spec" in { def go = … }`): in scope there only.
fn body_block(def: Node) -> Option<(u32, u32)> {
    let block = def
        .parent()
        .filter(|p| matches!(p.kind(), "block" | "indented_block" | "case_clause"))?;
    let body = std::iter::successors(Some(block), |n| n.parent())
        .find(|n| n.kind() == "template_body")?;
    (!super::misread_before(def, body))
        .then(|| (block.start_byte() as u32, block.end_byte() as u32))
}

fn is_plain_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && s.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

/// `text` without the backquotes around names that would be names without
/// them, but for a keyword (`` a.`type`.B `` is `a.type.B`): the quotes are
/// no part of the name, and Java, Kotlin and Groovy write none. Others
/// (`` `Content-Type` ``) keep theirs.
pub(crate) fn unquoted(text: &str) -> String {
    if !text.contains('`') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut parts = text.split('`');
    out.push_str(parts.next().unwrap_or(""));
    // Alternately inside and outside a pair of quotes.
    while let Some(inside) = parts.next() {
        let Some(after) = parts.next() else {
            out.push('`');
            out.push_str(inside);
            break;
        };
        if is_plain_name(inside) {
            out.push_str(inside);
        } else {
            out.push('`');
            out.push_str(inside);
            out.push('`');
        }
        out.push_str(after);
    }
    out
}

/// Whether `r` is a pattern's use of an extractor object rather than a call
/// the source writes: no other paren-less site has an argument count.
pub fn is_extractor_site(r: &RefRecord) -> bool {
    r.paren_less && r.arity == Some(1) && r.name == "unapply"
}

/// Whether a node of this kind declares something its type owns.
fn declares(kind: &str) -> bool {
    matches!(
        kind,
        "class_definition"
            | "object_definition"
            | "trait_definition"
            | "function_definition"
            | "function_declaration"
            | "val_definition"
            | "var_definition"
            | "val_declaration"
            | "var_declaration"
            | "class_parameter"
    )
}

/// The annotations written between a class's name (and type parameters)
/// and its parameter list, as byte ranges, in source order.
fn constructor_annotations(src: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for at in (0..src.len()).filter(|&i| src[i..].starts_with(b"class ")) {
        if at > 0 && (src[at - 1].is_ascii_alphanumeric() || src[at - 1] == b'_') {
            continue;
        }
        let mut i = skip_space(src, at + 6);
        while src.get(i).is_some_and(|b| is_word(*b) || *b == b'`') {
            i += 1;
        }
        i = skip_space(src, i);
        if src.get(i) == Some(&b'[') {
            i = skip_space(src, past_group(src, i));
        }
        let first = out.len();
        while src.get(i) == Some(&b'@') {
            let from = i;
            i += 1;
            while src.get(i).is_some_and(|b| is_word(*b) || *b == b'.') {
                i += 1;
            }
            // `@Since("1.0") (…)`: the first list is the annotation's when
            // it follows at once; one after a space is the parameters.
            if src.get(i) == Some(&b'(') {
                i = past_group(src, i);
            }
            out.push((from, i));
            i = skip_space(src, i);
        }
        let rest = &src[i.min(src.len())..];
        if ![&b"("[..], b"private", b"protected"]
            .iter()
            .any(|w| rest.starts_with(w))
        {
            out.truncate(first);
        }
    }
    out
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

fn skip_space(src: &[u8], mut i: usize) -> usize {
    while src.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    i
}

/// The offset after the bracketed group opening at `i`; string literals in
/// it are passed over. The end of the source where it never closes.
fn past_group(src: &[u8], mut i: usize) -> usize {
    let mut depth = 0usize;
    while let Some(b) = src.get(i) {
        match b {
            b'(' | b'[' => depth += 1,
            b')' | b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i + 1;
                }
            }
            b'"' => {
                i += 1;
                while src.get(i).is_some_and(|b| *b != b'"') {
                    i += if src[i] == b'\\' { 2 } else { 1 };
                }
            }
            _ => {}
        }
        i += 1;
    }
    src.len()
}

/// Each name an `import` clause list brings in, as `(offset, path, alias)`:
/// `a.b.{C, D => E}, c._` is `a.b.C`, `a.b.D` as `E`, and `c._`. Scala 3's
/// `D as E` reads the same; a hidden name (`D => _`) and a `given` selector
/// bring in none. `_root_.` is dropped.
fn imported_names(list: &str) -> Vec<(usize, String, String)> {
    let mut out = Vec::new();
    let mut add = |at: usize, prefix: &str, selector: &str| {
        let words: Vec<&str> = selector.split_whitespace().collect();
        let (name, alias) = match words.as_slice() {
            [name] => match name.split_once("=>") {
                Some((n, a)) => (n, a),
                None => (*name, ""),
            },
            [name, "=>" | "as", alias] => (*name, *alias),
            _ => return,
        };
        if name.is_empty() || name == "given" || alias == "_" {
            return;
        }
        let path = format!("{prefix}{name}");
        let path = path.strip_prefix("_root_.").unwrap_or(&path).to_string();
        let alias = if path.rsplit('.').next() == Some(alias) {
            String::new()
        } else {
            alias.to_string()
        };
        out.push((at, path, alias));
    };
    let (mut prefix, mut start) = (String::new(), 0);
    for (i, c) in list.char_indices().chain([(list.len(), ',')]) {
        if !matches!(c, '{' | '}' | ',') {
            continue;
        }
        let piece = &list[start..i];
        let at = start + (piece.len() - piece.trim_start().len());
        if c == '{' {
            prefix = piece.split_whitespace().collect();
        } else {
            add(at, &prefix, piece);
            if c == '}' {
                prefix.clear();
            }
        }
        start = i + 1;
    }
    out
}

/// Whether `node` (an identifier or a field access) stands where an
/// expression is evaluated: a block statement, an argument, an operand, a
/// definition's value or body, a branch, the receiver of a further access.
/// Names, patterns, parameters, types and the callee of a call with an
/// argument list are not.
/// `f _` / `obj.m _`: a method value, the target followed by `_`.
fn is_method_value(node: Node, src: &[u8]) -> bool {
    if node.kind() == "method_value" {
        return true;
    }
    let n = node.named_child_count();
    n == 2
        && node
            .named_child(1)
            .is_some_and(|w| w.utf8_text(src).unwrap_or("") == "_")
        && node
            .named_child(0)
            .is_some_and(|t| matches!(t.kind(), "identifier" | "field_expression"))
}

/// A position where a function is expected as often as a value: a call's
/// argument, a `val`/`var` initializer, a returned value, an operand of an
/// infix operator (`f andThen g`), an assignment's value.
fn value_position(node: Node) -> bool {
    let Some(p) = node.parent() else {
        return false;
    };
    let is = |field: &str| p.child_by_field_name(field) == Some(node);
    match p.kind() {
        "arguments" | "return_expression" => true,
        "infix_expression" => is("left") || is("right"),
        "val_definition" | "var_definition" => is("value"),
        "assignment_expression" => is("right"),
        _ => false,
    }
}

fn paren_less_position(node: Node) -> bool {
    let Some(p) = node.parent() else {
        return false;
    };
    let is = |field: &str| p.child_by_field_name(field) == Some(node);
    match p.kind() {
        "block"
        | "arguments"
        | "parenthesized_expression"
        | "tuple_expression"
        | "return_expression"
        | "interpolation"
        | "prefix_expression" => true,
        "infix_expression" => is("left") || is("right"),
        "field_expression" => is("value"),
        "val_definition" | "var_definition" | "match_expression" => is("value"),
        "function_definition" | "lambda_expression" | "case_clause" => is("body"),
        "if_expression" => is("consequence") || is("alternative"),
        "assignment_expression" => is("right"),
        _ => false,
    }
}

/// The types a template's self-type names (`self: Other with Log[T] =>`
/// gives `Other` and `Log`), as written, without type arguments.
fn self_type_names(def: Node, src: &[u8]) -> Vec<String> {
    fn collect(n: Node, src: &[u8], out: &mut Vec<String>) {
        match n.kind() {
            "type_identifier" | "stable_type_identifier" => {
                if let Ok(t) = n.utf8_text(src)
                    && !out.iter().any(|o| o == t)
                {
                    out.push(t.to_string());
                }
            }
            "generic_type" => {
                if let Some(t) = n.child_by_field_name("type") {
                    collect(t, src, out);
                }
            }
            "compound_type" | "annotated_type" | "infix_type" => {
                let mut c = n.walk();
                for ch in n.named_children(&mut c) {
                    if ch.kind() != "type_arguments" && ch.kind() != "refinement" {
                        collect(ch, src, out);
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    let Some(body) = def.child_by_field_name("body") else {
        return out;
    };
    let mut c = body.walk();
    for st in body
        .named_children(&mut c)
        .filter(|n| n.kind() == "self_type")
    {
        let mut c2 = st.walk();
        // The self reference's name (`self`, `_`) is an identifier, which
        // `collect` passes over.
        for t in st.named_children(&mut c2) {
            collect(t, src, &mut out);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    // WS20 gap 5: the `override` marker is recorded so dead-code can
    // cap an override of an out-of-tree base at medium.
    #[test]
    fn override_modifier_is_recorded() {
        let f = extract(
            "class A extends Ext {\n  override def hook(): Unit = {}\n  def plain(): Unit = {}\n}\n",
        );
        let marked = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == n)
                .unwrap_or_else(|| panic!("{n} not extracted"))
                .attributes
                .iter()
                .any(|a| a == "override")
        };
        assert!(marked("hook"));
        assert!(!marked("plain"));
    }

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_scala::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        ScalaPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.scala"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn member_calls_split_receiver_and_paren_less_sites_are_marked() {
        // `b.m()` is `m` through `b`, never a name "b.m"; `b.size` and a
        // bare `helper` are paren-less sites; names, params and the
        // callee of a call with arguments are not.
        let f = extract(
            "object Main {\n  def go(b: B): Int = {\n    b.m()\n    b.size\n    helper\n    helper2()\n  }\n}\n",
        );
        let calls: Vec<(&str, &str, bool)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str(), r.paren_less))
            .collect();
        assert!(calls.contains(&("m", "b", false)), "{calls:?}");
        let g = extract("object O { def f() = new Auction(1).behavior(2) }\n");
        assert!(
            g.references
                .iter()
                .any(|r| r.name == "behavior" && r.receiver_hint == "Auction")
        );
        assert!(calls.contains(&("size", "b", true)), "{calls:?}");
        assert!(calls.contains(&("helper", "", true)), "{calls:?}");
        assert!(calls.contains(&("helper2", "", false)), "{calls:?}");
        assert!(!calls.iter().any(|(n, _, _)| n.contains('.')), "{calls:?}");
        // Near-miss: the definition name, the parameter and the callee
        // `helper2` are never paren-less sites.
        assert!(
            !calls
                .iter()
                .any(|(n, _, p)| *p && matches!(*n, "go" | "helper2" | "Main")),
            "{calls:?}"
        );
    }

    #[test]
    fn plugin_loads() {
        let plugin = ScalaPlugin;
        assert_eq!(plugin.id(), "scala");
        assert!(plugin.extensions().contains(&".scala"));
        assert!(plugin.shebangs().contains(&"scala"));
    }

    #[test]
    fn extracts_definitions() {
        let src = "class Service { def run() {} }\nobject Main { def main() {} }\n";
        let f = extract(src);
        assert!(!f.definitions.is_empty(), "should extract definitions");
    }

    #[test]
    fn extracts_references() {
        let src = "def main() { greet() }\n";
        let f = extract(src);
        assert!(!f.references.is_empty(), "should extract references");
    }

    /// A `with` on a continuation line is a base like one on the first.
    #[test]
    fn a_with_on_its_own_line_names_a_base() {
        let o = extract(
            "class Svc extends Base(1)\n    with Logging\n    with Metrics { def f() = 1 }\n",
        );
        assert_eq!(
            o.definitions[0].base_types,
            vec![
                "Base".to_string(),
                "Logging".to_string(),
                "Metrics".to_string()
            ]
        );
    }

    /// WS14: a trait is a scope like a class: its methods are its own.
    #[test]
    fn trait_methods_are_owned_by_the_trait() {
        let o =
            extract("object Errs extends QueryBase with Compilation { def f() = 1 }\n");
        assert_eq!(
            o.definitions[0].base_types,
            vec!["QueryBase".to_string(), "Compilation".to_string()]
        );
        let f = extract("trait Logging { def logInfo(m: String): Unit = () }\n");
        assert!(
            f.definitions
                .iter()
                .any(|d| d.qualified_name == "Logging::logInfo"),
            "{:?}",
            f.definitions
        );
    }

    #[test]
    fn abstract_defs_are_bodiless_declarations() {
        let f = extract("trait Shape { def area(): Double }\ndef top(): Int\n");
        let d = f
            .definitions
            .iter()
            .find(|d| d.qualified_name == "Shape::area")
            .expect("abstract member");
        assert_eq!(d.variant, DefVariant::TraitMethod);
        assert!(d.attributes.iter().any(|a| a == "abstract"));
        // Outside any type there is nothing to own it.
        assert!(f.definitions.iter().all(|d| d.simple_name != "top"));
    }

    /// WS14b: types are recorded with their package path, kind and bases
    /// (a companion object apart from its class), and `this(…)` in an
    /// auxiliary constructor is a construction of the enclosing class,
    /// not a call named `this`.
    #[test]
    fn types_packages_and_constructor_delegation() {
        let f = extract(
            "package org.ex\npackage sql\n\
             trait Q extends Base { def a = 1 }\nobject Q { def a = 2 }\n\
             class C(n: Int) extends Q with T { def this(s: String) = this(s.length) }\n",
        );
        let types: Vec<(&str, &str, &str, Vec<&str>)> = f
            .type_spans
            .iter()
            .map(|t| {
                (
                    t.name.as_str(),
                    t.kind.as_str(),
                    t.package.as_str(),
                    t.bases.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            types,
            vec![
                ("Q", "trait", "org.ex.sql", vec!["Base"]),
                ("Q", "object", "org.ex.sql", vec![]),
                ("C", "class", "org.ex.sql", vec!["Q", "T"]),
            ],
            "{types:?}"
        );
        let names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"C"), "{names:?}");
        assert!(!names.contains(&"this"), "{names:?}");
    }

    /// C1: `f[Int]()` / `b.m[Int]()` are calls of `f` and of `m` through
    /// `b`, never names carrying `[Int]`.
    #[test]
    fn explicit_type_argument_calls_strip_the_arguments() {
        let f = extract(
            "object O {\n  def caller(b: B): Unit = {\n    genF[Int](1)\n    b.m[String](2)\n    genF(3)\n  }\n}\n",
        );
        let calls: Vec<(&str, &str)> = f
            .references
            .iter()
            .filter(|r| !r.paren_less)
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert_eq!(calls, vec![("genF", ""), ("m", "b"), ("genF", "")]);
    }

    /// WS16 (f): a supertype written with constructor arguments is still
    /// the class's base; calls carry their argument count (e).
    #[test]
    fn a_base_with_constructor_arguments_is_recorded() {
        let f = extract(
            "class Log(v: Int, p: String)\n  extends Compactible[Entry](v, spark, p) with Mixin {\n  def g = h(1, 2)\n}\n",
        );
        let t = f.type_spans.iter().find(|t| t.name == "Log").unwrap();
        assert_eq!(t.bases, vec!["Compactible[Entry]", "Mixin"]);
        let h = f.references.iter().find(|r| r.name == "h").unwrap();
        assert_eq!(h.arity, Some(2));
    }

    // WS22 (WS21 carry-over): the primary constructor spans the class
    // header, `def this` is a constructor named after its class, and
    // `new` / `extends Base(…)` / `this(…)` call them.
    #[test]
    fn constructors_and_constructions_are_recorded() {
        let f = extract(
            "class B(n: Int)\nclass C(x: Int) extends B(x) with T {\n  def this() = this(1)\n  def m(): Int = x\n}\nclass P { def go(): Unit = () }\nobject O { def r() = new C(1) }\n",
        );
        let ctors: Vec<(&str, u32)> = f
            .definitions
            .iter()
            .filter(|d| d.variant == DefVariant::Constructor)
            .map(|d| (d.qualified_name.as_str(), d.start_line))
            .collect();
        assert_eq!(ctors, vec![("B::B", 1), ("C::C", 2), ("C::C", 3)]);
        let primary = f
            .definitions
            .iter()
            .find(|d| d.qualified_name == "C::C")
            .unwrap();
        let m = f
            .definitions
            .iter()
            .find(|d| d.qualified_name == "C::m")
            .unwrap();
        assert!(
            primary.end_byte <= m.start_byte,
            "the body is not the constructor's"
        );
        let refs: Vec<(&str, &str, Option<u32>, bool)> = f
            .references
            .iter()
            .filter(|r| !r.paren_less)
            .map(|r| {
                (
                    r.name.as_str(),
                    r.receiver_hint.as_str(),
                    r.arity,
                    r.not_def.is_some(),
                )
            })
            .collect();
        assert!(refs.contains(&("B", "super", Some(1), true)), "{refs:?}");
        assert!(refs.contains(&("C", "", Some(1), true)), "{refs:?}");
        assert!(refs.contains(&("C", "C", Some(1), false)), "{refs:?}");
        // Near miss: a trait mixed in without arguments is no call, and a
        // class without a parameter list has no constructor node.
        assert!(!refs.iter().any(|r| r.0 == "T"), "{refs:?}");
        assert!(!f.definitions.iter().any(|d| d.qualified_name == "P::P"));
    }

    fn extract_with_refs(src: &str, refs: bool) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_scala::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        ScalaPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(refs),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.scala"),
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

    /// WS26 (gap 25): a method value — an argument, an initializer, an
    /// `andThen` operand, a return, `f _`, `obj.m _` — is a reference site
    /// only when the run asks for them; a block's last expression stays a
    /// paren-less call only, and `val` members and class parameters are
    /// data.
    #[test]
    fn method_values_are_reference_sites() {
        let src = "class C(val name: String) {\n\
                     val count = 1\n\
                     lazy val cache = 2\n\
                     def go(xs: List[Int]) = {\n\
                       xs.map(parse)\n\
                       val g = handle _\n\
                       val e = Pred.create(c).eval _\n\
                       val h = obj.m _\n\
                       val k = f andThen g2\n\
                       helper\n\
                     }\n\
                     def back() = { return made }\n\
                   }\n";
        let f = extract_with_refs(src, true);
        let got = value_refs(&f);
        for (recv, name) in [
            ("", "parse"),
            ("", "handle"),
            ("obj", "m"),
            ("", "f"),
            ("", "g2"),
            ("", "made"),
            ("Pred.create(c)", "eval"),
        ] {
            assert!(
                got.contains(&(recv.to_string(), name.to_string())),
                "missing {recv}.{name} in {got:?}"
            );
        }
        assert!(!got.iter().any(|(_, n)| n == "helper"), "{got:?}");
        // The receiver's own call is still recorded.
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "create" && !r.value_ref && !r.paren_less),
            "{:?}",
            f.references
        );
        assert_eq!(f.data_members, vec!["cache", "count", "name"]);
        let plain = extract_with_refs(src, false);
        assert!(value_refs(&plain).is_empty());
        assert!(plain.data_members.is_empty());
    }

    #[test]
    fn needless_backquotes_are_no_part_of_a_name() {
        let f = extract(
            "package a.`export`\nimport b.`type`.`C`\nimport b.`x-y`\n\
             object O { def `val`(): Int = 1; def `a b` = O.`val`(); def g = `x-y`.m() }\n",
        );
        let imports: Vec<&str> = f.imports.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(imports, ["a.export", "b.type.C", "b.`x-y`"]);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(names, ["O::val", "O::`a b`", "O::g"]);
        assert!(
            f.references.iter().any(|r| r.name == "val"),
            "{:?}",
            f.references
        );
        assert!(f.references.iter().any(|r| r.receiver_hint == "`x-y`"));
        assert_eq!(unquoted("a`b"), "a`b");
    }

    #[test]
    fn an_import_clause_list_is_split_into_names() {
        let names = |list: &str| -> Vec<String> {
            imported_names(list)
                .into_iter()
                .map(|(at, path, alias)| format!("{at} {path} {alias}").trim_end().into())
                .collect()
        };
        assert_eq!(names("a.b.C"), ["0 a.b.C"]);
        assert_eq!(names("a.G, a.K"), ["0 a.G", "5 a.K"]);
        assert_eq!(
            names("a.b.{C, D => E}, c._"),
            ["5 a.b.C", "8 a.b.D E", "17 c._"]
        );
        assert_eq!(names("a.{D as E}"), ["3 a.D E"]);
        assert_eq!(names("_root_.a.K"), ["0 a.K"]);
        // `=> _` hides a name, and `given` names no member.
        assert_eq!(names("a.{D => _, given, _}"), ["18 a._"]);
    }
}
