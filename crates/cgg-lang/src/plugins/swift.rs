//! Swift plugin — callable extraction.

use super::swift_spans::{self, Braces};
use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::collections::HashSet;
use std::path::Path;
use tree_sitter::{Node, Tree};

/// A build target a `Package.swift` declares ([`cgg_core::ViewRef`]): its
/// name, and in `detail` the factory that builds it and, on a second line,
/// the `path:` it is given, if any.
pub const TARGET_KIND: &str = "swift-target";
/// A type declaration ([`cgg_core::ViewRef`]): its full path, and in `detail`
/// the keyword that declares it (`struct`, `protocol`, `extension` …).
pub const TYPE_KIND: &str = "swift-type";
/// An `@testable` or `@_exported` import: the module, and in `detail` the
/// attribute's name.
pub const IMPORT_ATTR_KIND: &str = "swift-import";

/// A call written so that only a value can be called
/// ([`cgg_core::ViewRef`]): `done?(x)` and `self.done?(x)` run the closure an
/// optional holds, never a function of the name.
pub const VALUE_CALL_KIND: &str = "swift-value-call";

/// A name that stands for a type and is none itself, or a type written with
/// type arguments ([`cgg_core::ViewRef`]): `T` of `func f<T>()`, `Item` of
/// `associatedtype Item`, `Box` of `Box<A>`. Members of a value of one may be
/// of any type.
pub const OPEN_TYPE_KIND: &str = "swift-open-type";

#[derive(Debug)]
pub struct SwiftPlugin;

impl LanguagePlugin for SwiftPlugin {
    fn id(&self) -> &'static str {
        "swift"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".swift"]
    }
    fn parse_source(&self, _path: &Path, source: &[u8]) -> Option<Vec<u8>> {
        joined_raw_identifiers(source)
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            attributes: true,
            ..Default::default()
        }
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_swift::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "swift");
        // A `#if` inside a type body breaks the grammar's reading of the
        // type (the initializers it guards came out at file scope, bare
        // `init`): re-read a copy with the directives blanked, offsets
        // unchanged (`conditionals`).
        let reparsed = super::conditionals::reparse_without_conditionals(
            tree,
            source,
            &tree_sitter_swift::LANGUAGE.into(),
            super::conditionals::SWIFT,
        );
        let (tree, source) = match &reparsed {
            Some((t, s)) => (t, s.as_slice()),
            None => (tree, source),
        };
        let mut w = SwiftWalker {
            ctx: *ctx,
            source,
            facts: &mut facts,
            scope: Vec::new(),
            bases: Vec::new(),
            open_types: HashSet::new(),
            braces: Braces::default(),
            seen: HashSet::new(),
            lost: Vec::new(),
        };
        if tree.root_node().has_error() {
            let src = std::str::from_utf8(source).unwrap_or("");
            w.braces = swift_spans::braces(src);
        }
        w.walk(tree.root_node());
        w.record_lost_types(tree.root_node());
        if path.file_name().is_some_and(|n| n == "Package.swift") {
            record_targets(tree.root_node(), source, &mut facts);
        }
        facts.elements =
            crate::element_values::collect(false, tree, source).map(Box::new);
        facts
    }
}

/// ``func `adds two numbers`()``: the spaces in a raw identifier the file
/// declares, which the grammar takes for its end, as `_`. So a `"` or `\` in
/// the name of a function.
fn joined_raw_identifiers(source: &[u8]) -> Option<Vec<u8>> {
    let mut spaced: Vec<(usize, usize)> = Vec::new();
    let mut declared: HashSet<&[u8]> = HashSet::new();
    // A `"` ends the scan of any other name: a string may hold one backtick.
    let quoted = quoted_functions(source);
    declared.extend(&quoted);
    let mut at = 0;
    while let Some(open) = source[at..].iter().position(|b| *b == b'`') {
        let open = at + open;
        if !quoted.is_empty()
            && let Some(name) = in_backticks(source, open)
            && quoted.contains(name)
        {
            at = open + name.len();
            spaced.push((open, at));
            continue;
        }
        let inner = source[open + 1..]
            .iter()
            .take_while(|b| !matches!(b, b'`' | b'\n' | b'"' | b'\\'));
        let close = open + 1 + inner.count();
        if source.get(close) != Some(&b'`') {
            at = close;
            continue;
        }
        at = close + 1;
        let name = &source[open..at];
        if !name.contains(&b' ') {
            continue;
        }
        spaced.push((open, at));
        let before = source[..open].trim_ascii_end();
        let declares = ["func", "struct", "enum", "class", "case", "let", "var"];
        if before.len() < open && declares.iter().any(|k| before.ends_with(k.as_bytes()))
        {
            declared.insert(name);
        }
    }
    if declared.is_empty() {
        return None;
    }
    let mut out = source.to_vec();
    for (open, close) in spaced {
        if declared.contains(&source[open..close]) {
            let name = out[open..close].iter_mut();
            for b in name.filter(|b| matches!(**b, b' ' | b'"' | b'\\')) {
                *b = b'_';
            }
        }
    }
    Some(out)
}

/// The name that starts at the backtick `open`, up to the next one on its
/// line.
fn in_backticks(source: &[u8], open: usize) -> Option<&[u8]> {
    let end = source[open + 1..]
        .iter()
        .position(|b| matches!(b, b'`' | b'\n'))?;
    let name = &source[open..open + end + 2];
    name.ends_with(b"`").then_some(name)
}

/// The functions declared under a name with a `"` or `\` in it.
fn quoted_functions(source: &[u8]) -> HashSet<&[u8]> {
    let mut out = HashSet::new();
    let text = std::str::from_utf8(source).unwrap_or("");
    for open in text.match_indices("func `").map(|(i, _)| i + 5) {
        if let Some(name) = in_backticks(source, open)
            && name.iter().any(|b| matches!(b, b'"' | b'\\'))
            && matches!(source.get(open + name.len()), Some(b'(' | b'<'))
        {
            out.insert(name);
        }
    }
    out
}

/// The targets a package manifest declares: each `.target(name: "Core",
/// path: "Source")`, by whatever factory builds it. One written inside
/// another's `dependencies:` only names that target.
fn record_targets(root: Node, src: &[u8], facts: &mut FileFacts) {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.kind() == "call_expression"
            && let Some(callee) = n.child(0).and_then(|c| c.utf8_text(src).ok())
            && let Some((_, factory)) = callee.rsplit_once('.')
            && matches!(
                factory,
                "target" | "executableTarget" | "testTarget" | "macro" | "plugin"
            )
        {
            let literal = |label: &str| {
                let suffix = n.child_by_kind("call_suffix")?;
                let args = suffix.child_by_kind("value_arguments")?;
                let mut c = args.walk();
                let value = args
                    .named_children(&mut c)
                    .find(|a| {
                        a.child_by_field_name("name")
                            .and_then(|l| l.utf8_text(src).ok())
                            == Some(label)
                    })?
                    .child_by_field_name("value")?;
                let text = value.utf8_text(src).ok()?;
                let inner = text.strip_prefix('"')?.strip_suffix('"')?;
                (!inner.contains(['"', '\\'])).then(|| inner.to_string())
            };
            if let Some(name) = literal("name") {
                facts.view_refs.push(cgg_core::ViewRef {
                    kind: TARGET_KIND.into(),
                    name,
                    site_line: n.start_position().row as u32 + 1,
                    site_byte: n.start_byte() as u32,
                    detail: match literal("path") {
                        Some(path) => format!("{factory}\n{path}"),
                        None => factory.to_string(),
                    },
                });
            }
            continue;
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
}

/// The first child of a kind.
trait ChildByKind<'t> {
    fn child_by_kind(&self, kind: &str) -> Option<Node<'t>>;
}

impl<'t> ChildByKind<'t> for Node<'t> {
    fn child_by_kind(&self, kind: &str) -> Option<Node<'t>> {
        let mut c = self.walk();
        self.named_children(&mut c).find(|n| n.kind() == kind)
    }
}

struct SwiftWalker<'a> {
    /// The run's extraction switches, for the registrar-verb gate.
    ctx: crate::ExtractCtx<'a>,
    source: &'a [u8],
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// Supertypes and protocols of the enclosing type, innermost last
    /// (`class Sq: Base, Shape`, `extension Foo: Shape`).
    bases: Vec<Vec<String>>,
    /// The names recorded as [`OPEN_TYPE_KIND`].
    open_types: HashSet<&'a str>,
    /// The file's braces, where it has a syntax error.
    braces: Braces,
    /// Where the names of the types the grammar read are.
    seen: HashSet<usize>,
    /// The definitions of [`SwiftWalker::walk_lost_member`].
    lost: Vec<usize>,
}

impl<'a> SwiftWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }
    fn qn(&self, simple: &str) -> String {
        if self.scope.is_empty() {
            simple.to_string()
        } else {
            format!("{}.{simple}", self.scope.join("."))
        }
    }

    /// `let realm: Svc`, `var realm: Svc?` in the body of the type
    /// `node`: each typed stored or computed property, as a `self.<name>`
    /// local type of each of the type's own methods (see
    /// `super::record_member_fields`). A bare `realm` in a method reaches
    /// the property where no local or parameter of the name is in scope.
    fn record_member_fields(&mut self, node: Node, first_def: usize) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let header =
            std::str::from_utf8(&self.source[node.start_byte()..body.start_byte()])
                .unwrap_or("");
        let params = super::header_type_params(header);
        let mut fields: Vec<(String, String)> = Vec::new();
        let mut c = body.walk();
        for prop in body
            .named_children(&mut c)
            .filter(|n| n.kind() == "property_declaration")
        {
            self.property_fields(prop, &params, &mut fields);
        }
        let owner = self.scope.join(".");
        super::record_member_fields(
            self.facts,
            self.source,
            first_def,
            &owner,
            ".",
            "self.",
            &fields,
        );
    }

    /// The properties `prop` declares, each with its type.
    fn property_fields(
        &self,
        prop: Node,
        params: &[String],
        fields: &mut Vec<(String, String)>,
    ) {
        let mut pc = prop.walk();
        let ty = match prop
            .named_children(&mut pc)
            .find(|n| n.kind() == "type_annotation")
        {
            Some(a) => a
                .child_by_field_name("name")
                .and_then(|t| super::field_type("swift", self.text(t), params)),
            // `let z = Zz()` names its type by its value.
            None => prop
                .child_by_field_name("value")
                .and_then(|v| swift_value_type(v, self.source))
                .filter(|t| t.starts_with(char::is_uppercase)),
        };
        let Some(ty) = ty else { return };
        let mut nc = prop.walk();
        for pat in prop.children_by_field_name("name", &mut nc) {
            if let Some(id) = pat.child_by_field_name("bound_identifier") {
                fields.push((self.text(id).to_string(), ty.clone()));
            }
        }
    }

    /// Walks a declaration the grammar left outside the types it is in
    /// ([`swift_spans`]) as their member. `false` for any other node.
    fn walk_lost_member(&mut self, node: Node) -> bool {
        if !matches!(
            node.kind(),
            "class_declaration"
                | "protocol_declaration"
                | "function_declaration"
                | "init_declaration"
        ) {
            return false;
        }
        let (mut around, member) = self.braces.around(node.start_byte());
        if !member || around.len() <= self.scope.len() {
            return false;
        }
        around.reverse();
        let around: Vec<_> = around.iter().map(|t| &self.braces.types[*t]).collect();
        let path: Vec<String> = around.iter().map(|t| t.name.clone()).collect();
        if !path.starts_with(&self.scope) {
            return false;
        }
        let bases = around.iter().map(|t| t.bases.clone()).collect();
        let scope = std::mem::replace(&mut self.scope, path);
        let bases = std::mem::replace(&mut self.bases, bases);
        let first_def = self.facts.definitions.len();
        self.walk(node);
        self.lost.extend(first_def..self.facts.definitions.len());
        (self.scope, self.bases) = (scope, bases);
        true
    }

    /// The types the grammar read none of, and the typed properties of
    /// those it lost a member of, for that member.
    fn record_lost_types(&mut self, root: Node) {
        if self.lost.is_empty() {
            return;
        }
        let braces = std::mem::take(&mut self.braces);
        let owner = |t: &swift_spans::TypeSpan| {
            let mut path = vec![t.name.as_str()];
            let outer = braces.around(t.open).0;
            path.extend(outer.iter().map(|t| braces.types[*t].name.as_str()));
            path.reverse();
            path.join(".")
        };
        let owners: Vec<String> = braces.types.iter().map(owner).collect();
        // The typed properties of each type, and whether the grammar lost
        // them too.
        let mut fields: Vec<[Vec<(String, String)>; 2]> = Vec::new();
        fields.resize_with(owners.len(), Default::default);
        let mut stack = vec![(root, true)];
        while let Some((n, lost)) = stack.pop() {
            match n.kind() {
                "property_declaration" => {
                    if let (types, true) = braces.around(n.start_byte()) {
                        let into = &mut fields[types[0]][usize::from(lost)];
                        self.property_fields(n, &[], into);
                    }
                }
                kind @ ("source_file" | "ERROR" | "class_declaration" | "class_body") => {
                    let mut c = n.walk();
                    let lost = matches!(kind, "source_file" | "ERROR");
                    stack.extend(n.named_children(&mut c).map(|c| (c, lost)));
                }
                _ => {}
            }
        }
        let lost: HashSet<&str> = self
            .lost
            .iter()
            .filter_map(|d| self.facts.definitions[*d].qualified_name.rsplit_once('.'))
            .map(|(owner, _)| owner)
            .collect();
        let of_lost: Vec<bool> =
            owners.iter().map(|o| lost.contains(o.as_str())).collect();
        for (i, owner) in owners.iter().enumerate() {
            let t = &braces.types[i];
            if !self.seen.contains(&t.name_byte) {
                let line = self.source[..t.name_byte].iter().filter(|b| **b == b'\n');
                let site_line = line.count() as u32 + 1;
                for (kind, detail) in [
                    (super::CLASS_BASES_KIND, t.bases.join("\n")),
                    (TYPE_KIND, t.keyword.clone()),
                ] {
                    self.facts.view_refs.push(cgg_core::ViewRef {
                        kind: kind.into(),
                        name: owner.clone(),
                        site_line,
                        site_byte: t.name_byte as u32,
                        detail,
                    });
                }
            }
            if of_lost[i] {
                let [read, lost] = &fields[i];
                super::record_member_fields(
                    self.facts,
                    self.source,
                    0,
                    owner,
                    ".",
                    "self.",
                    lost,
                );
                super::record_method_fields(
                    self.facts,
                    self.source,
                    0,
                    owner,
                    ".",
                    "self.",
                    read,
                );
            }
        }
    }

    /// `@main struct App`, `@Suite struct S`: the attributes of a type,
    /// whose members the framework reaches through it. A type holding a
    /// `@Test` function is a suite of swift-testing without saying so.
    fn record_type_attributes(&mut self, node: Node, first_def: usize) {
        let mut attributes = super::attrs::collect(node, self.source);
        let owner = self.scope.join(".");
        let is = |a: &str, key: &str| {
            a.strip_prefix('@')
                .and_then(|a| a.split('(').next())
                .is_some_and(|a| a.trim() == key)
        };
        if !attributes.iter().any(|a| is(a, "Suite"))
            && self.facts.definitions[first_def..].iter().any(|d| {
                d.qualified_name
                    .strip_suffix(&d.simple_name)
                    .and_then(|o| o.strip_suffix('.'))
                    == Some(owner.as_str())
                    && d.attributes.iter().any(|a| is(a, "Test"))
            })
        {
            attributes.push("@Suite".to_string());
        }
        if !attributes.is_empty() {
            self.facts
                .attributed_containers
                .push(cgg_core::facts::AttributedContainer {
                    start_byte: node.start_byte() as u32,
                    end_byte: node.end_byte() as u32,
                    attributes,
                    owner,
                });
        }
    }

    fn walk(&mut self, node: Node) {
        if self.ctx.reference_sites {
            self.capture_value_positions(node);
        }
        if !self.braces.types.is_empty() && self.walk_lost_member(node) {
            return;
        }
        match node.kind() {
            "class_declaration"
            | "struct_declaration"
            | "enum_declaration"
            | "protocol_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                let bases = swift_bases(node, self.source);
                // By its full path (`Outer.Inner`), as its members' owner
                // is written, so an `extension Outer.Inner` meets it.
                if !name.is_empty() {
                    if let Some(n) = node.child_by_field_name("name") {
                        self.seen.insert(n.start_byte());
                    }
                    let full = self.qn(&name);
                    super::record_class_bases(self.facts, node, &full, &bases);
                    crate::member_values::record(
                        "swift",
                        node,
                        self.source,
                        full.clone(),
                        &bases,
                        self.facts,
                    );
                    let keyword = match node.child_by_field_name("declaration_kind") {
                        Some(k) => self.text(k).to_string(),
                        None => "protocol".to_string(),
                    };
                    self.facts.view_refs.push(cgg_core::ViewRef {
                        kind: TYPE_KIND.into(),
                        name: full,
                        site_line: node.start_position().row as u32 + 1,
                        site_byte: node.start_byte() as u32,
                        detail: keyword,
                    });
                }
                self.bases.push(bases);
                if !name.is_empty() {
                    self.scope.push(name);
                    let first_def = self.facts.definitions.len();
                    self.walk_children(node);
                    self.merge_initializers(node, first_def);
                    self.record_member_fields(node, first_def);
                    self.record_type_attributes(node, first_def);
                    self.scope.pop();
                } else {
                    self.walk_children(node);
                }
                self.bases.pop();
                return;
            }
            // `protocol P { func m() }`: a requirement with no body.
            // Recorded as P's member so a call typed `P` binds to the
            // declaration its conformers are dispatched from.
            "protocol_function_declaration" => {
                if !self.scope.is_empty() {
                    self.record_requirement(node);
                }
                return;
            }
            "function_declaration" => {
                self.record_function(node);
                self.walk_children(node);
                return;
            }
            "init_declaration" => {
                let qn = self.qn("init");
                let (sl, el) = (
                    (node.start_position().row as u32) + 1,
                    (node.end_position().row as u32) + 1,
                );
                self.facts.definitions.push(DefRecord {
                    simple_name: "init".into(),
                    qualified_name: qn,
                    variant: DefVariant::Constructor,
                    start_line: sl,
                    end_line: el,
                    start_byte: node.start_byte() as u32,
                    end_byte: node.end_byte() as u32,
                    signature_hint: super::extract_signature(self.text(node)),
                    visibility: String::new(),
                    attributes: swift_attributes(node, self.source),
                    // Its class's bases, as a method's: `super.init(…)`
                    // is looked up on them.
                    base_types: self.bases.last().cloned().unwrap_or_default(),
                    ..Default::default()
                });
                self.walk_children(node);
                return;
            }
            "import_declaration" => {
                self.record_import(node);
                return;
            }
            "call_expression" => {
                self.record_call(node);
                self.walk_children(node);
                return;
            }
            "property_declaration" => {
                self.record_local_type(node);
                self.record_property_initializer(node);
            }
            "if_statement" | "guard_statement" => self.record_optional_bindings(node),
            "type_parameter" | "associatedtype_declaration" | "user_type" => {
                self.record_open_type(node);
            }
            // `typealias G = F`.
            "typealias_declaration" => {
                let mut c = node.walk();
                let names: Vec<Node> =
                    node.children_by_field_name("name", &mut c).collect();
                if let [alias, target] = names.as_slice()
                    && let Some(replacement) =
                        super::field_type("swift", self.text(*target), &[])
                {
                    let name = self.qn(self.text(*alias));
                    self.facts.type_aliases.push(cgg_core::MacroAlias {
                        name,
                        replacement,
                        scope: String::new(),
                    });
                }
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// The type of the literal a method that is not the standard library's
    /// is called on.
    fn literal(&self, on: &crate::receiver::Peeled, callee: Node) -> Option<String> {
        let ty = literal_type(on.node)?;
        let suffix = callee.child_by_kind("navigation_suffix")?;
        let name = self.text(suffix.child_by_kind("simple_identifier")?);
        let known =
            cgg_core::stdlib::stdlib_names("swift").is_some_and(|std| std.contains(name));
        (!known).then(|| ty.to_string())
    }

    fn record_open_type(&mut self, node: Node) {
        let mut c = node.walk();
        let mut names = node
            .named_children(&mut c)
            .filter(|n| n.kind() == "type_identifier");
        let name = match node.kind() {
            "user_type" if node.child_by_kind("type_arguments").is_none() => None,
            // The last of `Core.Box<A>`.
            "user_type" => names.last(),
            "type_parameter" => names.next(),
            _ => node.child_by_field_name("name"),
        };
        let Some(name) = name.and_then(|n| n.utf8_text(self.source).ok()) else {
            return;
        };
        if self.open_types.insert(name) {
            self.facts.view_refs.push(cgg_core::ViewRef {
                kind: OPEN_TYPE_KIND.into(),
                name: name.to_string(),
                site_line: node.start_position().row as u32 + 1,
                site_byte: node.start_byte() as u32,
                detail: String::new(),
            });
        }
    }

    /// `static let x = make()`, `let y = make()` in the body of a type: a
    /// stored property's value that calls anything runs when the property
    /// is first used (a static one's) or with every initializer (an
    /// instance one's). Its calls, a closure's included, belong to the
    /// type's `<clinit>` / `<instance-init>`, as in Java and C#. A computed
    /// property's body and an observer's are not part of it.
    fn record_property_initializer(&mut self, node: Node) {
        if self.scope.is_empty() || !is_member_property(node) {
            return;
        }
        let mut c = node.walk();
        let values: Vec<Node> = node
            .children_by_field_name("value", &mut c)
            .filter(|v| calls_anything(*v))
            .collect();
        let (Some(first), Some(last)) = (values.first(), values.last()) else {
            return;
        };
        let static_member = node.child_by_kind("modifiers").is_some_and(|m| {
            let mut c = m.walk();
            m.named_children(&mut c).any(|k| {
                k.kind() == "property_modifier"
                    && matches!(self.text(k).trim(), "static" | "class")
            })
        });
        let (name, variant) = if static_member {
            (cgg_core::STATIC_INITIALIZER_NAME, DefVariant::StaticMethod)
        } else {
            (
                cgg_core::INSTANCE_INITIALIZER_NAME,
                DefVariant::InherentMethod,
            )
        };
        let line = first.start_position().row as u32 + 1;
        self.facts.definitions.push(DefRecord {
            simple_name: name.to_string(),
            qualified_name: self.qn(name),
            variant,
            start_line: line,
            end_line: last.end_position().row as u32 + 1,
            start_byte: first.start_byte() as u32,
            end_byte: last.end_byte() as u32,
            signature_hint: format!("{name} at line {line}"),
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    /// One initializer of each kind per run of the type's properties
    /// (`super::merge_class_initializers`).
    fn merge_initializers(&mut self, node: Node, first_def: usize) {
        let own = [
            self.qn(cgg_core::STATIC_INITIALIZER_NAME),
            self.qn(cgg_core::INSTANCE_INITIALIZER_NAME),
        ];
        let is_own = |d: &DefRecord| own.contains(&d.qualified_name);
        if self.facts.definitions[first_def..]
            .iter()
            .filter(|d| is_own(d))
            .nth(1)
            .is_none()
        {
            return;
        }
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let breakers = super::initializer_breakers(
            body,
            &[
                "property_declaration",
                "function_declaration",
                "init_declaration",
                "typealias_declaration",
                "protocol_function_declaration",
            ],
            &[],
            |m| {
                m.child_by_field_name("computed_value").is_some()
                    || m.child_by_kind("willset_didset_block").is_some()
            },
        );
        super::merge_class_initializers(
            self.facts,
            first_def,
            [&own[0], &own[1]],
            &breakers,
        );
    }

    /// `let x: Svc = …`, `let x = Svc(…)`, `let x = Svc.init(…)` written in
    /// a function (or at file scope): the local's declared or constructed
    /// type, so `x.m()` binds through `Svc` rather than by name (or by a
    /// guess from the variable's name). A type's own properties are its
    /// fields (`record_member_fields`); a declaration binding several
    /// names, or a value that is not a construction, records nothing.
    fn record_local_type(&mut self, node: Node) {
        if is_member_property(node) {
            return;
        }
        let mut nc = node.walk();
        let names: Vec<Node> = node.children_by_field_name("name", &mut nc).collect();
        let [pat] = names.as_slice() else {
            return;
        };
        let Some(id) = pat.child_by_field_name("bound_identifier") else {
            return;
        };
        let var_name = self.text(id).to_string();
        let mut tc = node.walk();
        let annotated = node
            .named_children(&mut tc)
            .find(|n| n.kind() == "type_annotation")
            .and_then(|a| a.child_by_field_name("name"))
            .and_then(|t| super::field_type("swift", self.text(t), &[]));
        let valued = || {
            let mut vc = node.walk();
            let v = node.children_by_field_name("value", &mut vc).next()?;
            swift_value_type(v, self.source)
        };
        let type_name = annotated.or_else(valued);
        if var_name.is_empty() {
            return;
        }
        // A global: this file's when `private`, else the whole module's
        // (`cgg_resolve::member_types::share_swift_globals`), which also
        // needs to know of one whose type is not readable.
        if node.parent().is_some_and(|p| p.kind() == "source_file") {
            let mut mc = node.walk();
            let private = node
                .named_children(&mut mc)
                .filter(|n| n.kind() == "modifiers")
                .any(|m| self.text(m).contains("private"));
            let end_byte = if private {
                self.source.len() as u32
            } else {
                u32::MAX
            };
            self.facts.module_types.push(cgg_core::ModuleType {
                var_name,
                type_name: type_name.unwrap_or_default(),
                decl_byte: node.start_byte() as u32,
                start_byte: 0,
                end_byte,
                mutable: false,
            });
            return;
        }
        let Some(type_name) = type_name else { return };
        self.facts.local_types.push(cgg_core::LocalType {
            var_name,
            type_name,
            scope_byte: node.start_byte() as u32,
            type_module: String::new(),
        });
    }

    /// `if let x = make() {`, `guard let x = Db.shared() else {`: each
    /// name bound by the condition, typed by its value as a local's is.
    fn record_optional_bindings(&mut self, node: Node) {
        for (name, value) in crate::value_copies::optional_bindings(node) {
            if let Some(v) = value
                && let Some(type_name) = swift_value_type(v, self.source)
            {
                let var_name = self.text(name).to_string();
                self.facts.local_types.push(cgg_core::LocalType {
                    var_name,
                    type_name,
                    scope_byte: node.start_byte() as u32,
                    type_module: String::new(),
                });
            }
        }
    }

    /// Value positions, when the run records reference sites: a function
    /// named without being called — `#selector(tap)`, a call's argument
    /// (`xs.map(transform)`, `sorted(by: compare)`), a property's or
    /// local's initializer (`let f = self.handle`, `let g = Self.process`),
    /// an assignment's value and a returned value. Recorded the way the
    /// call would be — `f` bare, `m` through `self`, a type or a variable
    /// — marked `value_ref`. A key path (`\C.name`) is not one, a name a
    /// local binds is dropped through the Swift locals, and a name some
    /// type declares as a property through `FileFacts::data_members`
    /// (both in `value_refs::prune`). A selector written as a call
    /// (`#selector(C.m(_:))`) is recorded as that call already.
    fn capture_value_positions(&mut self, node: Node) {
        let values: Vec<Node> = match node.kind() {
            "selector_expression" => node.named_child(0).into_iter().collect(),
            "value_argument" => node.child_by_field_name("value").into_iter().collect(),
            "property_declaration" => {
                // A property a type declares is data: a bare name of it is
                // that property, not a same-named function.
                if is_member_property(node) {
                    let mut c = node.walk();
                    for pat in node.children_by_field_name("name", &mut c) {
                        if let Some(id) = pat.child_by_field_name("bound_identifier") {
                            let name = self.text(id).to_string();
                            if !self.facts.data_members.contains(&name) {
                                self.facts.data_members.push(name);
                            }
                        }
                    }
                }
                let mut c = node.walk();
                node.children_by_field_name("value", &mut c).collect()
            }
            "assignment" => node.child_by_field_name("result").into_iter().collect(),
            "control_transfer_statement" => {
                node.child_by_field_name("result").into_iter().collect()
            }
            _ => return,
        };
        for v in values {
            self.value_ref_in(v);
        }
    }

    fn value_ref_in(&mut self, v: Node) {
        let (name_node, recv) = match v.kind() {
            "simple_identifier" => (v, String::new()),
            "navigation_expression" => {
                let Some(target) = v.child_by_field_name("target") else {
                    return;
                };
                let recv = match target.kind() {
                    "self_expression" => "self".to_string(),
                    "simple_identifier" => self.text(target).to_string(),
                    _ => return,
                };
                let Some(name) = v
                    .child_by_field_name("suffix")
                    .and_then(|s| s.child_by_field_name("suffix"))
                    .filter(|n| n.kind() == "simple_identifier")
                else {
                    return;
                };
                (name, recv)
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

    fn record_function(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        if name.is_empty() {
            return;
        }
        let is_static = node
            .children(&mut node.walk())
            .any(|c| c.kind() == "modifiers" && self.text(c).contains("static"));
        let nested = super::nested_in_function(
            node,
            &["function_body"],
            &["class_body", "enum_class_body", "protocol_body"],
        );
        let variant = if is_static {
            DefVariant::StaticMethod
        } else if nested.is_some() || self.scope.is_empty() {
            DefVariant::FreeFunction
        } else {
            DefVariant::InherentMethod
        };
        let qn = self.qn(&name);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: name,
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes: swift_attributes(node, self.source),
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
        if let (Some(block), Some(d)) = (nested, self.facts.definitions.last_mut()) {
            super::mark_nested(d, block);
        }
    }

    fn record_requirement(&mut self, node: Node) {
        let Some(name) = node
            .child_by_field_name("name")
            .filter(|n| n.kind() == "simple_identifier")
            .map(|n| self.text(n).to_string())
        else {
            return;
        };
        if name.is_empty() {
            return;
        }
        let qn = self.qn(&name);
        self.facts.definitions.push(DefRecord {
            simple_name: name,
            qualified_name: qn,
            variant: DefVariant::TraitMethod,
            start_line: (node.start_position().row as u32) + 1,
            end_line: (node.end_position().row as u32) + 1,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            // A declaration, not a target: duck-typed fan-out prefers
            // the conformers when one survives.
            attributes: vec!["abstract".to_string()],
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    fn record_import(&mut self, node: Node) {
        let path = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "identifier")
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        if path.is_empty() {
            return;
        }
        if let Some(m) = node.child_by_kind("modifiers") {
            let attrs = self.text(m).to_string();
            for attr in ["testable", "_exported"] {
                if attrs
                    .split_whitespace()
                    .any(|a| a.strip_prefix('@') == Some(attr))
                {
                    self.facts.view_refs.push(cgg_core::ViewRef {
                        kind: IMPORT_ATTR_KIND.into(),
                        name: path.clone(),
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                        detail: attr.to_string(),
                    });
                }
            }
        }
        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: "import".into(),
            path,
            alias: String::new(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
        });
    }

    fn record_call(&mut self, node: Node) {
        // call_expression -> first child is callee (simple_identifier or navigation_expression)
        let callee = node.child(0);
        let Some(callee) = callee else { return };
        let mut typed_receiver = false;
        let (name, recv) = match callee.kind() {
            "simple_identifier" => (self.text(callee).to_string(), String::new()),
            "navigation_expression" => {
                // `(f).m()`, `(o as! Foo).m()`, `Foo().m()`, `f!.m()`,
                // `(try await x).m()`: the value or the type the
                // receiver's shape stands for (`crate::receiver`).
                let target = callee
                    .child_by_field_name("target")
                    .map(|n| {
                        let p = crate::receiver::peel("swift", n, self.source);
                        match p.type_name().or_else(|| self.literal(&p, callee)) {
                            Some(t) => {
                                typed_receiver = true;
                                t
                            }
                            None => self.text(p.node).to_string(),
                        }
                    })
                    .unwrap_or_default();
                let suffix = callee
                    .children(&mut callee.walk())
                    .find(|c| c.kind() == "navigation_suffix")
                    .and_then(|s| {
                        s.children(&mut s.walk())
                            .find(|c| c.kind() == "simple_identifier")
                    })
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                (suffix, target)
            }
            // `Wrap<Int>.s()` where the grammar reads `Wrap < Int > .s()`.
            "prefix_expression" => match misparsed_generic_member_call(node, self.source)
            {
                Some(parts) => parts,
                None => return,
            },
            _ => return,
        };
        if name.is_empty() {
            return;
        }
        let context = if recv.is_empty() {
            name.clone()
        } else {
            format!("{recv}.{name}")
        };
        // `done?(x)`. On another receiver `o.done?(x)` may call an optional
        // requirement of an `@objc` protocol. (`done!(x)` is not recorded.)
        let calls_value = matches!(recv.as_str(), "" | "self")
            && node.child(1).is_some_and(|next| {
                let end = if next.kind() == "call_suffix" {
                    next.start_byte()
                } else {
                    next.end_byte()
                };
                self.source[callee.start_byte()..end]
                    .trim_ascii_end()
                    .ends_with(b"?")
            });
        if calls_value {
            self.facts.view_refs.push(cgg_core::ViewRef {
                kind: VALUE_CALL_KIND.into(),
                name: name.clone(),
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
                detail: String::new(),
            });
        }
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: recv,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            typed_receiver,
            arity: call_arity(node),
            arg_labels: call_labels(node, self.source),
            ..Default::default()
        });
        // Shape B: a handler passed by name to a registration call.
        let extra = super::registrar::capture(&self.ctx, node, self.source, &context);
        extra.into_facts(self.facts);
        self.record_inline_handlers(node, &context);
    }

    /// Shape C: a closure handed to a registration call, `Lambda.run {
    /// … }`, becomes a `handler_at_<line>` callable the framework rule can
    /// enter. Only for a call some rule names with its receiver: the verb
    /// alone (`run`) would mint one for every `MainActor.run { … }`.
    fn record_inline_handlers(&mut self, node: Node, context: &str) {
        if !self.ctx.is_registrar_context(context) {
            return;
        }
        let route = super::registrar::route_of(node, self.source);
        for closure in super::registrar::inline_closures(node) {
            let line = (closure.start_position().row as u32) + 1;
            let simple = format!("handler_at_{line}");
            self.facts.definitions.push(DefRecord {
                simple_name: simple.clone(),
                qualified_name: self.qn(&simple),
                variant: DefVariant::NamedClosure,
                start_line: line,
                end_line: (closure.end_position().row as u32) + 1,
                start_byte: closure.start_byte() as u32,
                end_byte: closure.end_byte() as u32,
                signature_hint: super::extract_signature(self.text(closure)),
                visibility: String::new(),
                attributes: vec!["synthetic".to_string()],
                ..Default::default()
            });
            self.facts.references.push(RefRecord {
                name: simple,
                receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                site_line: line,
                site_byte: closure.start_byte() as u32,
                context: context.to_string(),
                route: route.clone(),
                name_arg: super::registrar::name_arg_of(node, self.source),
                slot: super::registrar::handler_slot(closure, node, self.source),
                ..Default::default()
            });
        }
    }
}

/// Whether `node` declares a property in the body of a type.
fn is_member_property(node: Node) -> bool {
    node.parent().is_some_and(|p| {
        matches!(p.kind(), "class_body" | "enum_class_body" | "protocol_body")
    })
}

/// Whether a value calls anything or holds a closure.
fn calls_anything(value: Node) -> bool {
    let mut stack = vec![value];
    while let Some(n) = stack.pop() {
        if matches!(n.kind(), "call_expression" | "lambda_literal") {
            return true;
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    false
}

/// The type a literal has where nothing else says (`"x".words()`).
fn literal_type(n: Node) -> Option<&'static str> {
    Some(match n.kind() {
        "line_string_literal" | "multi_line_string_literal" | "raw_string_literal" => {
            "String"
        }
        "integer_literal" | "hex_literal" | "bin_literal" | "oct_literal" => "Int",
        "real_literal" => "Double",
        "boolean_literal" => "Bool",
        "array_literal" => "Array",
        "dictionary_literal" => "Dictionary",
        _ => return None,
    })
}

/// [`crate::receiver::value_type`], with `Svc.init(…)` read as the `Svc` it
/// constructs.
fn swift_value_type(value: Node, src: &[u8]) -> Option<String> {
    let ty = crate::receiver::value_type("swift", value, src)?;
    Some(ty.strip_suffix(".init()").map(str::to_string).unwrap_or(ty))
}

/// How many arguments a Swift call passes, for overload narrowing
/// ([`cgg_core::RefRecord::arity`], WS23): its value arguments plus each
/// trailing closure. `None` when the call has no argument suffix.
fn call_arity(call: Node) -> Option<u32> {
    let suffix = call
        .children(&mut call.walk())
        .find(|c| c.kind() == "call_suffix")?;
    let mut n = 0u32;
    for c in suffix.named_children(&mut suffix.walk()) {
        match c.kind() {
            "value_arguments" => {
                n += c
                    .named_children(&mut c.walk())
                    .filter(|a| a.kind() == "value_argument")
                    .count() as u32;
            }
            "lambda_literal" | "annotated_lambda" => n += 1,
            _ => {}
        }
    }
    Some(n)
}

/// The argument labels a Swift call writes (`f(1, at: x) { }` is `_`,
/// `at`, `{`), for overload narrowing by label
/// ([`cgg_core::RefRecord::arg_labels`]); empty when no argument is
/// labeled, where the count alone says as much.
fn call_labels(call: Node, src: &[u8]) -> Vec<String> {
    let Some(suffix) = call
        .children(&mut call.walk())
        .find(|c| c.kind() == "call_suffix")
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut labeled = false;
    for c in suffix.named_children(&mut suffix.walk()) {
        match c.kind() {
            "value_arguments" => {
                for a in c.named_children(&mut c.walk()) {
                    if a.kind() != "value_argument" {
                        continue;
                    }
                    match a
                        .child_by_field_name("name")
                        .and_then(|n| n.utf8_text(src).ok())
                    {
                        Some(l) => {
                            labeled = true;
                            out.push(l.trim().to_string());
                        }
                        None => out.push("_".to_string()),
                    }
                }
            }
            "lambda_literal" | "annotated_lambda" => out.push("{".to_string()),
            _ => {}
        }
    }
    if labeled { out } else { Vec::new() }
}

/// `Wrap<Int>.s()` in expression position is parsed as two comparisons,
/// `Wrap < (Int > (.s()))`, with `.s()` an implicit-member call. Swift's
/// comparison operators do not associate, so `a < b > c` is never valid
/// source: that nesting, written with no space before `<` or between `>`
/// and `.`, is a generic type's static member call. Returns `(member,
/// type)` with the type's arguments dropped (`("s", "Wrap")`), or `None`
/// for anything else, including a real implicit-member call (`.make()`).
fn misparsed_generic_member_call(call: Node, src: &[u8]) -> Option<(String, String)> {
    let prefix = call.child(0)?;
    if prefix.kind() != "prefix_expression"
        || prefix.child_by_field_name("operation")?.kind() != "."
    {
        return None;
    }
    let member = prefix.child_by_field_name("target")?;
    if member.kind() != "simple_identifier" {
        return None;
    }
    let close = call.parent()?;
    let open = close.parent()?;
    let is_cmp = |n: Node, op: &str, rhs: Node| {
        n.kind() == "comparison_expression"
            && n.child_by_field_name("op").is_some_and(|o| o.kind() == op)
            && n.child_by_field_name("rhs") == Some(rhs)
    };
    if !is_cmp(close, ">", call) || !is_cmp(open, "<", close) {
        return None;
    }
    let ty = open.child_by_field_name("lhs")?;
    let lt = open.child_by_field_name("op")?;
    let gt = close.child_by_field_name("op")?;
    if !matches!(ty.kind(), "simple_identifier" | "navigation_expression")
        || ty.end_byte() != lt.start_byte()
        || gt.end_byte() != prefix.start_byte()
    {
        return None;
    }
    let text = |n: Node| n.utf8_text(src).unwrap_or("").to_string();
    Some((text(member), text(ty)))
}

/// A function's attributes as written (`@Test("adds")`, `@IBAction`), with
/// the override marker its keyword stands for.
fn swift_attributes(node: Node, source: &[u8]) -> Vec<String> {
    super::attrs::with_override_marker(node, super::attrs::collect(node, source))
}

/// The types a Swift type declaration inherits from or conforms to, as
/// written minus generic arguments (`Ext.Base<T>` -> `Ext.Base`).
fn swift_bases(node: Node, source: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in node.children(&mut node.walk()) {
        if c.kind() != "inheritance_specifier" {
            continue;
        }
        let Some(t) = c.child_by_field_name("inherits_from") else {
            continue;
        };
        let text = t.utf8_text(source).unwrap_or("");
        let bare = text.split('<').next().unwrap_or(text).trim();
        if !bare.is_empty() && !out.iter().any(|x| x == bare) {
            out.push(bare.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_of_functions_and_types_are_recorded() {
        let f = extract(
            "@Test(\"adds\", arguments: [1])
func a() {}
struct S {
  @Test func b() {}
  init() {}
  struct Inner { init() {} }
}
@main struct App { static func main() async {} }
@_cdecl(\"x_y\") public func c() {}
class V {
  @IBAction private func tap(_ s: Any) {}
  @MainActor override func z() {}
}
",
        );
        let attrs = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.qualified_name == n)
                .unwrap_or_else(|| panic!("{n}"))
                .attributes
                .clone()
        };
        assert_eq!(attrs("a"), ["@Test(\"adds\", arguments: [1])"]);
        assert_eq!(attrs("S.b"), ["@Test"]);
        assert_eq!(attrs("c"), ["@_cdecl(\"x_y\")"]);
        assert_eq!(attrs("V.tap"), ["@IBAction"]);
        assert_eq!(attrs("V.z"), ["@MainActor", "override"]);
        assert!(attrs("S.init").is_empty());
        let types: Vec<_> = f
            .attributed_containers
            .iter()
            .map(|c| (c.owner.as_str(), c.attributes.join(" ")))
            .collect();
        assert_eq!(
            types,
            [("S", "@Suite".to_string()), ("App", "@main".to_string())]
        );
    }

    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    // WS20 gap 5: the `override` marker is recorded so dead-code can
    // cap an override of an out-of-tree base at medium.
    #[test]
    fn override_modifier_is_recorded() {
        let f = extract(
            "class A: ExtBase {\n    override func hook() { }\n    func plain() { }\n}\n",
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
        p.set_language(&tree_sitter_swift::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        SwiftPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.swift"),
            &tree,
            src.as_bytes(),
        )
    }

    /// REGRESSION: a `#if` inside a type body made the grammar close the
    /// body at the directive, so the initializers it guarded came out at
    /// file scope as a bare `init` with no type.
    #[test]
    fn initializers_under_a_conditional_keep_their_type() {
        let src = "struct Box {}\n\
                   extension Box where T == Int {\n\
                   \x20   #if canImport(CoreGraphics)\n\
                   \x20       public init(a: Int) { x = 1 }\n\
                   \x20       public init(b: Int) { x = 2 }\n\
                   \x20   #else\n\
                   \x20       public init(b: Int) { x = 3 }\n\
                   \x20   #endif\n\
                   }\n\
                   struct Model {\n\
                   \x20   public init() {}\n\
                   \x20   #if compiler(>=6.3) && !os(tvOS)\n\
                   \x20       public var size: Int { 1 }\n\
                   \x20   #endif\n\
                   }\n";
        let f = extract(src);
        let inits: Vec<(&str, u32)> = f
            .definitions
            .iter()
            .filter(|d| d.simple_name == "init")
            .map(|d| (d.qualified_name.as_str(), d.start_line))
            .collect();
        assert_eq!(
            inits,
            [
                ("Box.init", 4),
                ("Box.init", 5),
                ("Box.init", 7),
                ("Model.init", 11)
            ],
            "{inits:?}"
        );
    }

    #[test]
    fn class_methods() {
        let src = "class Service {\n  init(name: String) {}\n  func run() {}\n  static func create() -> Service { return Service(name: \"\") }\n}\n";
        let f = extract(src);
        let qns: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(qns.contains(&"Service.init"), "got: {qns:?}");
        assert!(qns.contains(&"Service.run"), "got: {qns:?}");
        assert!(qns.contains(&"Service.create"), "got: {qns:?}");
    }

    #[test]
    fn free_function() {
        let src = "func greet(_ name: String) { print(name) }\n";
        let f = extract(src);
        assert!(
            f.definitions.iter().any(
                |d| d.simple_name == "greet" && d.variant == DefVariant::FreeFunction
            )
        );
    }

    #[test]
    fn import_captured() {
        let src = "import Foundation\nfunc f() {}\n";
        let f = extract(src);
        assert!(f.imports.iter().any(|i| i.path == "Foundation"));
    }

    #[test]
    fn call_expressions() {
        let src = "func f() { greet(\"x\"); obj.run() }\n";
        let f = extract(src);
        assert!(
            f.references.iter().any(|r| r.name == "greet"),
            "refs: {:?}",
            f.references
        );
    }

    #[test]
    fn protocol_requirements_are_declarations_and_conformances_are_bases() {
        let f = extract(
            "protocol Shape: Base { func area() -> Double }\nclass Sq: Shape { func area() -> Double { return 1 } }\n",
        );
        let req = f
            .definitions
            .iter()
            .find(|d| d.qualified_name == "Shape.area")
            .expect("protocol requirement");
        assert_eq!(req.variant, DefVariant::TraitMethod);
        assert!(req.attributes.iter().any(|a| a == "abstract"));
        let imp = f
            .definitions
            .iter()
            .find(|d| d.qualified_name == "Sq.area")
            .expect("conformer");
        assert_eq!(imp.base_types, vec!["Shape"]);
    }

    /// C1: `Wrap<Int>.s()` is parsed as `Wrap < Int > .s()`; it is a
    /// call of `s` on `Wrap`.
    #[test]
    fn generic_type_static_call_misparsed_as_comparison() {
        let f =
            extract("func caller() {\n  Wrap<Int>.s()\n  foo(M.Wrap<String>.t(1))\n}\n");
        let calls: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert!(calls.contains(&("s", "Wrap")), "{calls:?}");
        assert!(calls.contains(&("t", "M.Wrap")), "{calls:?}");
    }

    /// Near-miss: real comparisons and a real implicit-member call are
    /// not read as generic calls.
    #[test]
    fn comparisons_and_implicit_members_are_not_generic_calls() {
        let f = extract(
            "func caller(a: Int, b: Int, c: Int) {\n  if a < b && c > d.e() {}\n  let x: W = .make()\n}\n",
        );
        let calls: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert_eq!(calls, vec![("e", "d")]);
    }

    #[test]
    fn an_initializer_carries_its_class_bases() {
        let f = extract("class Car: Engine { override init() { super.init(power: 1) } }");
        let init = f
            .definitions
            .iter()
            .find(|d| d.qualified_name == "Car.init")
            .unwrap();
        assert_eq!(init.base_types, vec!["Engine"]);
        assert!(
            init.attributes.iter().any(|a| a == "override"),
            "{:?}",
            init.attributes
        );
    }

    fn extract_swift(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_swift::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        SwiftPlugin.extract(
            &crate::ExtractCtx::plain().for_language("swift"),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/main.swift"),
            &tree,
            src.as_bytes(),
        )
    }

    /// WS24: the closure handed to `Lambda.run` is a handler the
    /// aws-lambda rule can enter; `MainActor.run { … }` shares the verb and
    /// not the receiver, and mints nothing.
    #[test]
    fn a_closure_handed_to_a_receiver_named_registrar_is_a_handler() {
        let f = extract_swift(
            "Lambda.run { (c, n: String, cb) in\n  greet(n)\n}\nfunc w() async {\n  await MainActor.run {\n    other()\n  }\n}\nLambda.run(handle)\n",
        );
        let handlers: Vec<(&str, u32)> = f
            .definitions
            .iter()
            .filter(|d| d.simple_name.starts_with("handler_at_"))
            .map(|d| (d.simple_name.as_str(), d.end_line))
            .collect();
        assert_eq!(handlers, vec![("handler_at_1", 3)]);
        let refs: Vec<(&str, &str)> = f
            .references
            .iter()
            .filter(|r| r.receiver_hint == cgg_core::VALUE_REF_HINT)
            .map(|r| (r.name.as_str(), r.context.as_str()))
            .collect();
        assert_eq!(
            refs,
            vec![("handler_at_1", "Lambda.run"), ("handle", "Lambda.run")]
        );
    }

    fn extract_with_refs(src: &str, refs: bool) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_swift::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        SwiftPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(refs),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.swift"),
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

    /// WS26 (gap 25): a function named without being called is a
    /// reference site — `#selector(tap)`, an argument, an initializer, an
    /// assignment, a return — only when the run asks for them; a key path
    /// and a string are not, and a type's properties are recorded as data.
    #[test]
    fn function_values_are_reference_sites() {
        let src = "class C {\n\
                     var name: String = \"\"\n\
                     let f = Self.process\n\
                     func go(xs: [Int]) -> Int {\n\
                       button.addTarget(self, action: #selector(tap), for: .touchUpInside)\n\
                       let ys = xs.map(transform)\n\
                       let zs = xs.sorted(by: compare)\n\
                       let g = self.handle\n\
                       h = helper\n\
                       use(\\C.name)\n\
                       log(\"named\")\n\
                       return made\n\
                     }\n\
                   }\n";
        let f = extract_with_refs(src, true);
        let got = value_refs(&f);
        for (recv, name) in [
            ("Self", "process"),
            ("", "tap"),
            ("", "transform"),
            ("", "compare"),
            ("self", "handle"),
            ("", "helper"),
            ("", "made"),
        ] {
            assert!(
                got.contains(&(recv.to_string(), name.to_string())),
                "missing {recv}.{name} in {got:?}"
            );
        }
        let names: Vec<&str> = got.iter().map(|(_, n)| n.as_str()).collect();
        assert!(!names.contains(&"name"), "{got:?}");
        assert!(!names.contains(&"named"), "{got:?}");
        assert_eq!(f.data_members, vec!["name".to_string(), "f".to_string()]);
        let plain = extract_with_refs(src, false);
        assert!(value_refs(&plain).is_empty());
        assert!(plain.data_members.is_empty());
    }
}
