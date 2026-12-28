//! C# plugin.
//!
//! Two-phase AST pass over `tree-sitter-c-sharp`:
//!
//! * **Definitions** — `class_declaration`, `struct_declaration`,
//!   `record_declaration`, `interface_declaration` contribute to the
//!   scope stack (they don't themselves produce callables, but their
//!   methods do). `method_declaration`, `constructor_declaration`,
//!   `destructor_declaration`, and `local_function_statement` become
//!   callables. Accessors (`get`/`set`) of a property are emitted as
//!   `Property` variants.
//! * **References** — `invocation_expression` with callee either an
//!   `identifier` or a `member_access_expression` (`obj.Foo`,
//!   `Ns.Sub.Foo`).
//! * **Imports** — `using_directive` records: plain `using Ns;`,
//!   aliased `using A = Ns.X;`, and `using static Ns.X;` are all
//!   captured; v1 resolves only the plain and aliased forms.
//!
//! Limitations: partial classes are merged only by exact name
//! (behavior matches most IDEs at the scope level, but cross-file
//! overload resolution is not modeled); generics, extension methods
//! with special dispatch, and explicit interface implementations are
//! best-effort.

use std::path::Path;

use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use tree_sitter::{Node, Tree};

use crate::LanguagePlugin;

#[derive(Debug)]
pub struct CSharpPlugin;

/// The first `namespace N` a line of `source` opens with.
fn written_namespace(source: &[u8]) -> Option<String> {
    std::str::from_utf8(source).ok()?.lines().find_map(|l| {
        let name = l
            .strip_prefix("namespace ")?
            .split(['{', ';', '/'])
            .next()?
            .trim();
        (!name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_')))
        .then(|| name.to_string())
    })
}

/// The span a `using` is in scope over when it is written inside a
/// `namespace N { … }` body: from the directive to the end of that body.
/// `None` for one of the file, or below a file-scoped `namespace N;`.
fn cs_using_scope(node: Node) -> Option<(u32, u32)> {
    let mut cur = node.parent();
    while let Some(n) = cur {
        if n.kind() == "namespace_declaration" {
            return Some((node.start_byte() as u32, n.end_byte() as u32));
        }
        cur = n.parent();
    }
    None
}

impl LanguagePlugin for CSharpPlugin {
    fn id(&self) -> &'static str {
        "csharp"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".cs", ".csx", ".cshtml"]
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            dyn_uses: true,
            visibility: true,
            attributes: true,
            impls: true,
            value_refs: true,
            ..Default::default()
        }
    }

    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_c_sharp::LANGUAGE.into()
    }

    /// C# 14 extension blocks (`extension(Widget w) { … }`), which the
    /// grammar reads as a broken constructor named `extension`: parsed as
    /// a nested type, see [`extension_blocks`].
    fn parse_source(&self, _path: &Path, source: &[u8]) -> Option<Vec<u8>> {
        let blocks = extension_blocks(source);
        (!blocks.is_empty()).then(|| rewrite_extension_blocks(source, &blocks))
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "csharp");
        // C# 14 extension blocks: the tree was parsed from a rewrite that
        // reads each block as a nested type (`parse_source`); a re-parse
        // below starts from the same rewrite, and the walker knows each
        // block by where it starts.
        let extensions = extension_blocks(source);
        let rewritten = (!extensions.is_empty())
            .then(|| rewrite_extension_blocks(source, &extensions));
        // A tree the grammar could not parse because `#if`/`#else` split a
        // statement or a declaration is re-read from a copy with the
        // directives blanked out (byte offsets and lines unchanged).
        let reparsed = super::conditionals::reparse_without_conditionals(
            tree,
            rewritten.as_deref().unwrap_or(source),
            &tree_sitter_c_sharp::LANGUAGE.into(),
            super::conditionals::CSHARP,
        );
        let (tree, source) = match &reparsed {
            Some((t, s)) => (t, s.as_slice()),
            None => (tree, source),
        };
        let razor_bases = super::markup::component_bases(path, source, ctx.tree_files());
        let mut w = Walker {
            ctx: *ctx,
            razor_bases,
            source,
            facts: &mut facts,
            scope: Vec::new(),
            bases: Vec::new(),
            extensions: &extensions,
        };
        w.record_top_level_statements(tree.root_node());
        w.walk(tree.root_node());
        // Nothing of the file's structure survived the parse: the namespace
        // is read off its line.
        if facts.packages.is_empty()
            && facts.classes.is_empty()
            && tree.root_node().has_error()
        {
            facts.packages.extend(written_namespace(source));
        }
        // A positional record's constructor and `Deconstruct`/…: call
        // targets the source never writes.
        super::generated::csharp(tree.root_node(), source, &mut facts);
        if ctx.deadcode_signals {
            facts.dyn_uses = super::dynuse::extract(tree, source, "csharp");
            facts.property_uses = super::csharp_properties::collect(tree, source);
        }
        // Handlers this file's sibling markup (`X.xaml`, `X.razor`,
        // `X.tscn`) binds to an event: entries, never edges.
        let handlers: Vec<super::markup::Handler<'_>> = facts
            .definitions
            .iter()
            .map(|d| super::markup::Handler {
                name: &d.simple_name,
                signature: &d.signature_hint,
            })
            .collect();
        let bindings = super::markup::bindings(path, &handlers, ctx.tree_files());
        facts.markup_bindings = bindings;
        facts
    }
}

/// The kind of a [`cgg_core::ViewRef`] naming the method a Unity call
/// finds by name; `detail` is `own` for one of the calling behaviour and
/// `sent` for a message any behaviour may answer.
pub const UNITY_MESSAGE_KIND: &str = "unity-message";

/// `IDisposable`, `Foo.IBar<T>`: named as .NET names interfaces.
fn is_interface_name(base: &str) -> bool {
    let bare = base.split('<').next().unwrap_or(base);
    let mut c = bare.rsplit('.').next().unwrap_or(bare).chars();
    c.next() == Some('I') && c.next().is_some_and(char::is_uppercase)
}

#[derive(Clone, Debug)]
enum Scope {
    Namespace(String),
    Type(String),
}

impl Scope {
    fn name(&self) -> &str {
        match self {
            Scope::Namespace(s) | Scope::Type(s) => s.as_str(),
        }
    }
}

struct Walker<'a> {
    source: &'a [u8],
    /// Per-run extraction switches; see `crate::ExtractCtx`.
    ctx: crate::ExtractCtx<'a>,
    facts: &'a mut FileFacts,
    scope: Vec<Scope>,
    /// Base list of the enclosing type, innermost last — `: IJob` is
    /// what makes `Execute` an entry point, and only the type says so.
    bases: Vec<Vec<String>>,
    /// The file's C# 14 extension blocks, by where each starts.
    extensions: &'a [ExtensionBlock],
    /// The component whose `.razor` file this is the code-behind of, and
    /// the bases that file gives it.
    razor_bases: Option<(String, Vec<String>)>,
}

impl<'a> Walker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }

    /// The attributes of a class a framework rule reads for the member
    /// they name (`rules::class_attributes_read`).
    fn record_class_attributes(&mut self, node: Node, name: &str) {
        let read = cgg_core::frameworks::rules::class_attributes_read("csharp");
        self.record_attributes_naming_members(node, name, read);
    }

    /// The attributes of a method's parameters that name a member of its
    /// class (`rules::parameter_attributes_read`), recorded as the class's.
    fn record_parameter_attributes(&mut self, node: Node) {
        let Some(Scope::Type(class)) = self.scope.last() else {
            return;
        };
        let Some(params) = node.child_by_field_name("parameters") else {
            return;
        };
        let class = class.clone();
        let read = cgg_core::frameworks::rules::parameter_attributes_read("csharp");
        for p in params.named_children(&mut params.walk()) {
            self.record_attributes_naming_members(p, &class, read);
        }
    }

    fn record_attributes_naming_members(
        &mut self,
        node: Node,
        owner: &str,
        read: &[&str],
    ) {
        let attributes: Vec<String> = super::attrs::collect(node, self.source)
            .into_iter()
            .filter(|a| read.iter().any(|r| a.contains(r)))
            .collect();
        if !attributes.is_empty() {
            self.facts
                .attributed_containers
                .push(cgg_core::AttributedContainer {
                    start_byte: node.start_byte() as u32,
                    end_byte: node.end_byte() as u32,
                    attributes,
                    owner: owner.to_string(),
                });
        }
    }

    /// `Invoke("Tick", 1f)`, `StartCoroutine(nameof(Fade))`,
    /// `other.SendMessage("Hit")` in a file importing Unity: the engine
    /// looks the method up by that name
    /// (`cgg_resolve::frameworks::dotnet::unity_message_edges`).
    fn record_unity_message(&mut self, node: Node) {
        let Some(f) = node.child_by_field_name("function") else {
            return;
        };
        let callee = self.text(f);
        let (receiver, verb) = callee.rsplit_once('.').unwrap_or(("", callee));
        let own = match verb {
            "Invoke" | "InvokeRepeating" | "StartCoroutine" => true,
            "SendMessage" | "SendMessageUpwards" | "BroadcastMessage" => false,
            _ => return,
        };
        let receiver = receiver.trim_end_matches('?');
        if own && !matches!(receiver, "" | "this" | "base")
            || !self
                .facts
                .imports
                .iter()
                .any(|i| i.path == "UnityEngine" || i.path.starts_with("UnityEngine."))
        {
            return;
        }
        let args: Vec<Node> = node
            .child_by_field_name("arguments")
            .map(|a| a.named_children(&mut a.walk()).collect())
            .unwrap_or_default();
        // `MonoBehaviour.Invoke(name, time)`; a delegate's `Invoke` takes
        // what it was declared with.
        if verb == "Invoke" && args.len() != 2 {
            return;
        }
        let Some(first) = args.first().and_then(|a| a.named_child(0).or(Some(*a))) else {
            return;
        };
        let text = self.text(first).trim();
        let name = text
            .strip_prefix("nameof(")
            .and_then(|t| t.strip_suffix(')'))
            .map(|t| t.rsplit('.').next().unwrap_or(t))
            .or_else(|| text.strip_prefix('"').and_then(|t| t.strip_suffix('"')))
            .unwrap_or("")
            .trim();
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return;
        }
        let name = name.to_string();
        self.facts.view_refs.push(cgg_core::ViewRef {
            kind: UNITY_MESSAGE_KIND.into(),
            name,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            detail: if own { "own" } else { "sent" }.into(),
        });
    }

    /// `View()`, `View("Name", model)`, `PartialView(…)` in an MVC
    /// controller (`XController`): the view it renders, as
    /// `X/Name` (`X/` when the action's own name is the view's).
    fn record_mvc_view(&mut self, node: Node) {
        let Some(Scope::Type(class)) = self.scope.last() else {
            return;
        };
        let Some(stem) = class.strip_suffix("Controller").filter(|s| !s.is_empty())
        else {
            return;
        };
        let Some(f) = node.child_by_field_name("function") else {
            return;
        };
        let callee = self.text(f);
        let callee = callee
            .strip_prefix("this.")
            .or_else(|| callee.strip_prefix("base."))
            .unwrap_or(callee);
        if callee != "View" && callee != "PartialView" {
            return;
        }
        let first = node
            .child_by_field_name("arguments")
            .and_then(|a| a.named_child(0))
            .and_then(|a| a.named_child(0).or(Some(a)));
        let name = match first {
            Some(a)
                if a.kind() == "string_literal"
                    || a.kind() == "verbatim_string_literal" =>
            {
                self.text(a)
                    .trim_start_matches('@')
                    .trim_matches('"')
                    .to_string()
            }
            _ => String::new(),
        };
        let view = format!("{stem}/{name}");
        self.facts.view_refs.push(cgg_core::ViewRef {
            kind: "mvc-view".into(),
            name: view,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            detail: String::new(),
        });
    }

    /// The statements a program writes outside every type (`Program.cs`):
    /// the body of a method of `Program`, spanning them and the local
    /// functions among them, so that what they call has a caller.
    ///
    /// They stand ahead of every type and namespace. A statement after
    /// one, or after something the parser gave up on, is the debris of a
    /// declaration it lost, and names no program.
    fn record_top_level_statements(&mut self, root: Node) {
        let mut span: Option<(Node, Node)> = None;
        let mut runs = false;
        let mut stack: Vec<Node> = vec![root];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "compilation_unit" | "preproc_if" | "preproc_elif" | "preproc_else" => {
                    let children: Vec<Node> = n.named_children(&mut n.walk()).collect();
                    stack.extend(children.into_iter().rev());
                }
                "global_statement" => {
                    runs |= n
                        .named_child(0)
                        .is_some_and(|s| s.kind() != "local_function_statement");
                    span = Some((span.map_or(n, |(first, _)| first), n));
                }
                "ERROR"
                | "namespace_declaration"
                | "file_scoped_namespace_declaration" => break,
                k if k.ends_with("_declaration") => break,
                _ => {}
            }
        }
        let Some((first, last)) = span.filter(|_| runs) else {
            return;
        };
        self.facts.definitions.push(DefRecord {
            simple_name: cgg_core::TOP_LEVEL_STATEMENTS_NAME.into(),
            qualified_name: format!("Program.{}", cgg_core::TOP_LEVEL_STATEMENTS_NAME),
            variant: DefVariant::StaticMethod,
            start_line: line_range(first).0,
            end_line: line_range(last).1,
            start_byte: first.start_byte() as u32,
            end_byte: last.end_byte() as u32,
            signature_hint: "top-level statements".into(),
            vis: cgg_core::Vis::Private,
            ..Default::default()
        });
    }

    /// The extension block `member` is declared directly in (a method of
    /// `extension(Widget w) { … }`), if any.
    fn extension_of(&self, member: Node) -> Option<&'a ExtensionBlock> {
        if member.kind() != "method_declaration" {
            return None;
        }
        let block = member
            .parent()
            .filter(|p| p.kind() == "declaration_list")?
            .parent()?;
        self.extensions.iter().find(|b| b.at == block.start_byte())
    }

    fn walk(&mut self, node: Node) {
        crate::closure_types::record("csharp", node, self.source, self.facts);
        match node.kind() {
            "namespace_declaration" | "file_scoped_namespace_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if !name.is_empty() {
                    // The full namespace, nested blocks joined, so the
                    // resolver knows which namespaces the workspace
                    // declares — including a file-scoped one, whose
                    // members' qualified names do not carry it.
                    let mut full: Vec<&str> = self
                        .scope
                        .iter()
                        .filter_map(|s| match s {
                            Scope::Namespace(n) => Some(n.as_str()),
                            Scope::Type(_) => None,
                        })
                        .collect();
                    full.push(name.as_str());
                    let full = full.join(".");
                    if node.kind() == "namespace_declaration" {
                        self.facts.inline_modules.push(cgg_core::InlineModule {
                            start_byte: node.start_byte() as u32,
                            end_byte: node.end_byte() as u32,
                            path: full.clone(),
                        });
                    }
                    if !self.facts.packages.contains(&full) {
                        self.facts.packages.push(full);
                    }
                    self.scope.push(Scope::Namespace(name));
                    self.walk_children(node);
                    self.scope.pop();
                } else {
                    self.walk_children(node);
                }
                return;
            }
            // A C# 14 extension block, read as a nested type: its members
            // are members of the enclosing static class, each an extension
            // method of the receiver (see `record_named`).
            "class_declaration"
                if self.extensions.iter().any(|b| b.at == node.start_byte()) =>
            {
                self.walk_children(node);
                return;
            }
            "class_declaration"
            | "struct_declaration"
            | "record_declaration"
            | "record_struct_declaration"
            | "interface_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                // A primary constructor passes arguments to the base's
                // (`class X() : Executor<T>("id")`); they are not part of
                // the type, and read as written the class lost its base.
                let mut bases =
                    super::attrs::base_types_with_ctor_args(node, self.source);
                if let Some((component, given)) = &self.razor_bases
                    && *component == name
                    && !self.scope.iter().any(|s| matches!(s, Scope::Type(_)))
                    && bases.iter().all(|b| is_interface_name(b))
                {
                    bases.extend(given.iter().cloned());
                }
                self.record_class_attributes(node, &name);
                if !name.is_empty() {
                    // Every type, bodiless ones included: see the Java
                    // plugin. A chain that finds nothing then proves the
                    // member is outside the tree (`base.M()`).
                    let mut parts: Vec<&str> =
                        self.scope.iter().map(|s| s.name()).collect();
                    parts.push(&name);
                    if node
                        .children(&mut node.walk())
                        .any(|c| c.kind() == "type_parameter_list")
                    {
                        self.facts.generic_types.push(parts.join("."));
                    }
                    self.facts.classes.push(cgg_core::ClassDecl {
                        class_qn: parts.join("."),
                        base_types: bases.clone(),
                        line: (node.start_position().row as u32) + 1,
                    });
                }
                if !name.is_empty() {
                    self.scope.push(Scope::Type(name));
                    let owner: Vec<&str> = self.scope.iter().map(|s| s.name()).collect();
                    crate::member_values::record(
                        "csharp",
                        node,
                        self.source,
                        owner.join("."),
                        &bases,
                        self.facts,
                    );
                    self.bases.push(bases);
                    let first_def = self.facts.definitions.len();
                    self.walk_children(node);
                    if let Some(body) = node.child_by_field_name("body") {
                        // An expression-bodied property (`int X => F();`)
                        // is no callable unless `--property-edges`: its
                        // calls have no definition to fall to.
                        let breakers = super::initializer_breakers(
                            body,
                            &[
                                "field_declaration",
                                "method_declaration",
                                "constructor_declaration",
                                "destructor_declaration",
                                "operator_declaration",
                                "conversion_operator_declaration",
                                "property_declaration",
                            ],
                            &[],
                            |m| {
                                m.kind() == "property_declaration"
                                    && m.children(&mut m.walk())
                                        .any(|c| c.kind() == "arrow_expression_clause")
                            },
                        );
                        let own = |simple: &str| {
                            let mut parts: Vec<&str> =
                                self.scope.iter().map(|s| s.name()).collect();
                            parts.push(simple);
                            parts.join(".")
                        };
                        let (s, i) = (
                            own(cgg_core::STATIC_INITIALIZER_NAME),
                            own(cgg_core::INSTANCE_INITIALIZER_NAME),
                        );
                        super::merge_class_initializers(
                            self.facts,
                            first_def,
                            [&s, &i],
                            &breakers,
                        );
                    }
                    self.record_member_fields(node, first_def);
                    self.scope.pop();
                } else {
                    self.bases.push(bases);
                    self.walk_children(node);
                }
                self.bases.pop();
                return;
            }
            "delegate_declaration" => {
                crate::member_values::record_delegate(node, self.source, self.facts);
            }
            "method_declaration" | "local_function_statement" => {
                let from = self.facts.definitions.len();
                self.record_method(node, DefVariant::InherentMethod);
                self.record_parameter_attributes(node);
                // `partial void OnLoaded();` and its implementing part: a
                // hook whose other half is often generated (designer
                // files, source generators) or outside the tree; calls to
                // an unimplemented one are compiled away.
                if node.kind() == "method_declaration"
                    && has_modifier(node, "partial")
                    && let Some(d) = self.facts.definitions.last_mut()
                {
                    d.attributes.push(PARTIAL_DECLARATION.to_string());
                }
                // An interface member without a default body, or an
                // `abstract` one: a declaration. An `extern` method's body
                // is out of tree and a `partial` part's in its other half.
                let bodiless = node.kind() == "method_declaration"
                    && node.child_by_field_name("body").is_none()
                    && !node
                        .children(&mut node.walk())
                        .any(|c| c.kind() == "arrow_expression_clause")
                    && !has_modifier(node, "extern")
                    && !has_modifier(node, "partial");
                super::attrs::mark_abstract_from(
                    &mut self.facts.definitions,
                    from,
                    bodiless,
                );
                self.walk_children(node);
                return;
            }
            "constructor_declaration" => {
                self.record_method(node, DefVariant::Constructor);
                self.record_constructor_initializer(node);
                self.walk_children(node);
                return;
            }
            // `new Foo(…)`: a call of `Foo`'s constructor, looked up on
            // the type as a construction receiver is.
            "object_creation_expression" => {
                if let Some(ty) =
                    crate::receiver::constructed_type("csharp", node, self.source)
                {
                    self.push_construction(node, &ty);
                }
                self.walk_children(node);
                return;
            }
            // `Foo f = new(…)`: the type is the declaration's.
            "implicit_object_creation_expression" => {
                let declared = node
                    .parent()
                    .filter(|p| p.kind() == "variable_declarator")
                    .and_then(|p| p.parent())
                    .filter(|p| p.kind() == "variable_declaration")
                    .and_then(|d| d.child_by_field_name("type"))
                    .filter(|t| {
                        matches!(
                            t.kind(),
                            "identifier" | "qualified_name" | "generic_name"
                        )
                    })
                    .map(|t| {
                        let t = self.text(t);
                        t.split('<').next().unwrap_or(t).trim().to_string()
                    });
                if let Some(ty) = declared {
                    self.push_construction(node, &ty);
                }
                self.walk_children(node);
                return;
            }
            "destructor_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| format!("~{}", self.text(n)))
                    .unwrap_or_default();
                if !name.is_empty() {
                    self.record_named(node, &name, DefVariant::Destructor);
                }
                self.walk_children(node);
                return;
            }
            "property_declaration"
                if self.ctx.property_sites
                    && node
                        .children(&mut node.walk())
                        .any(|c| c.kind() == "arrow_expression_clause") =>
            {
                // `int N => 2;` under `--property-edges`: an
                // expression-bodied property is its own getter, recorded
                // as `A.N.get` like an accessor's.
                if let Some(n) = node.child_by_field_name("name") {
                    let prop = self.text(n).to_string();
                    if !prop.is_empty() {
                        self.record_named_in(
                            node,
                            Some(&prop),
                            "get",
                            DefVariant::Property,
                        );
                    }
                }
                self.walk_children(node);
                return;
            }
            "accessor_declaration" => {
                // get/set accessors inside a property, named by their
                // keyword. Under `--property-edges` the property's name
                // joins the qualified name (`A.Size.get`), so a read of
                // `a.Size` can find its getter; the simple name stays the
                // keyword, so no call by name ever reaches an accessor.
                let name = node
                    .children(&mut node.walk())
                    .find(|c| matches!(c.kind(), "get" | "set" | "init"))
                    .map(|n| n.kind().to_string())
                    .unwrap_or_else(|| "accessor".to_string());
                let property = self
                    .ctx
                    .property_sites
                    .then(|| {
                        node.parent()
                            .filter(|p| p.kind() == "accessor_list")
                            .and_then(|p| p.parent())
                            .filter(|p| p.kind() == "property_declaration")
                            .and_then(|p| p.child_by_field_name("name"))
                            .map(|n| self.text(n).to_string())
                            .filter(|n| !n.is_empty())
                    })
                    .flatten();
                self.record_named_in(
                    node,
                    property.as_deref(),
                    &name,
                    DefVariant::Property,
                );
                self.walk_children(node);
                return;
            }
            "using_directive" => {
                self.record_using(node);
                return;
            }
            // A field's declared type types calls and method groups
            // through it (`_svc.M()`, `Create(_svc.M)`): recorded with the
            // locals, whose file-wide reading applies where no local of
            // the name is declared in the calling function.
            "local_declaration_statement" | "field_declaration" => {
                self.record_local_type(node);
                self.record_field_initializer(node);
                self.walk_children(node);
                return;
            }
            "using_statement" => self.record_local_type(node),
            "foreach_statement"
            | "declaration_pattern"
            | "catch_declaration"
            | "declaration_expression" => self.record_bound_type(node),
            // `public Svc S { get; } = Make();`: an auto-property's
            // initializer runs like a field's (an expression body `=> …`
            // is a getter, recorded elsewhere).
            "property_declaration"
                if node
                    .child_by_field_name("value")
                    .is_some_and(|v| v.kind() != "arrow_expression_clause") =>
            {
                self.record_field_initializer(node);
                self.walk_children(node);
                return;
            }
            // Value positions where a method group can stand: an argument
            // (`Select(F)`, `new EventHandler(this.H)`, `nameof(F)`), the
            // right of an assignment (`evt += H`, `f = F`), a variable
            // initializer (`Func<int> f = F`), a `return`, an
            // expression body, a collection initializer, and a C# 12
            // collection expression (`Tools = [GetWeather]`).
            "argument"
            | "assignment_expression"
            | "variable_declarator"
            | "return_statement"
            | "arrow_expression_clause"
            | "initializer_expression"
            | "collection_expression"
                if self.ctx.reference_sites =>
            {
                self.record_method_groups(node);
                self.walk_children(node);
                return;
            }
            "invocation_expression" => {
                self.record_mvc_view(node);
                self.record_unity_message(node);
                if let Some(r) = self.ref_from_invoke(node) {
                    // Shape B: `app.MapGet("/x", Handler)` — the minimal
                    // API's whole routing surface lives in argument
                    // position, so the callee alone tells us nothing.
                    let context = if r.receiver_hint.is_empty() {
                        r.name.clone()
                    } else {
                        format!("{}.{}", r.receiver_hint, r.name)
                    };
                    self.facts.references.push(r);
                    let extra =
                        super::registrar::capture(&self.ctx, node, self.source, &context);
                    extra.into_facts(self.facts);
                }
                self.walk_children(node);
                return;
            }
            _ => {}
        }
        self.walk_children(node);
    }

    fn walk_children(&mut self, node: Node) {
        let mut cursor = node.walk();
        if cursor.goto_first_child() {
            loop {
                self.walk(cursor.node());
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    fn record_method(&mut self, node: Node, variant: DefVariant) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let simple = self.text(name_node).to_string();
        if simple.is_empty() {
            return;
        }
        self.record_named(node, &simple, variant);
    }

    /// [`Self::record_named`] with an extra qualifier segment before the
    /// simple name (a property's accessor: `A.Size.get`).
    fn record_named_in(
        &mut self,
        node: Node,
        inner: Option<&str>,
        simple: &str,
        variant: DefVariant,
    ) {
        let before = self.facts.definitions.len();
        self.record_named(node, simple, variant);
        if let Some(inner) = inner
            && let Some(d) = self.facts.definitions.get_mut(before)
            && let Some(cut) = d.qualified_name.len().checked_sub(simple.len())
        {
            d.qualified_name.insert_str(cut, &format!("{inner}."));
        }
    }

    fn record_named(&mut self, node: Node, simple: &str, variant: DefVariant) {
        let mut parts: Vec<&str> = self.scope.iter().map(|s| s.name()).collect();
        parts.push(simple);
        let qn = parts.join(".");
        let (sl, el) = line_range(node);
        self.facts.definitions.push(DefRecord {
            simple_name: simple.to_string(),
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: {
                let sig = super::extract_signature(self.text(node));
                match self.extension_of(node) {
                    Some(block) => block.method_signature(&sig),
                    None => sig,
                }
            },
            visibility: String::new(),
            vis: csharp_vis(node),
            // Verbatim, so `[HttpGet("/users")]` keeps its route.
            attributes: {
                let mut a = super::attrs::collect(node, self.source);
                // Implements a member some base declares: the `override`
                // modifier, or an explicit interface implementation
                // (`void IFoo.Bar()`), callable only through `IFoo`. Like
                // Java's `@Override`, it says the runtime reaches this
                // through the base, which may be outside the tree.
                if has_modifier(node, "override")
                    || node
                        .children(&mut node.walk())
                        .any(|c| c.kind() == "explicit_interface_specifier")
                {
                    a.push("override".to_string());
                }
                a
            },
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    /// `static readonly Reg R = Reg.Register("x", (o, x) => o.M(x));`:
    /// a field or auto-property initializer that calls anything runs when
    /// the type is first used (a static member's) or with every
    /// constructor (an instance member's). Its calls, a lambda's
    /// included, belong to a callable named as the JVM names the two,
    /// `<clinit>` / `<instance-init>` (`cgg_core::STATIC_INITIALIZER_NAME`),
    /// spanning the declaration: a dead-code root, as a static
    /// constructor is.
    fn record_field_initializer(&mut self, node: Node) {
        if node.kind() == "local_declaration_statement"
            || !node.parent().is_some_and(|p| {
                p.kind() == "declaration_list"
                    && p.parent().is_some_and(|t| {
                        matches!(
                            t.kind(),
                            "class_declaration"
                                | "struct_declaration"
                                | "record_declaration"
                                | "record_struct_declaration"
                                | "interface_declaration"
                        ) && !self.extensions.iter().any(|b| b.at == t.start_byte())
                    })
            })
        {
            return;
        }
        let values: Vec<Node> = if node.kind() == "property_declaration" {
            node.child_by_field_name("value").into_iter().collect()
        } else {
            let mut c = node.walk();
            node.named_children(&mut c)
                .filter(|n| n.kind() == "variable_declaration")
                .flat_map(|v| {
                    let mut vc = v.walk();
                    v.named_children(&mut vc)
                        .filter(|d| d.kind() == "variable_declarator")
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        let calls = values.iter().any(|v| {
            let mut stack = vec![*v];
            while let Some(n) = stack.pop() {
                if matches!(
                    n.kind(),
                    "invocation_expression"
                        | "object_creation_expression"
                        | "implicit_object_creation_expression"
                        | "lambda_expression"
                        | "anonymous_method_expression"
                ) {
                    return true;
                }
                let mut k = n.walk();
                stack.extend(n.named_children(&mut k));
            }
            false
        });
        if !calls {
            return;
        }
        let static_member = has_modifier(node, "static") || has_modifier(node, "const");
        let name = if static_member {
            cgg_core::STATIC_INITIALIZER_NAME
        } else {
            cgg_core::INSTANCE_INITIALIZER_NAME
        };
        let at = self.facts.definitions.len();
        self.record_named(
            node,
            name,
            if static_member {
                DefVariant::StaticMethod
            } else {
                DefVariant::InherentMethod
            },
        );
        if let Some(d) = self.facts.definitions.get_mut(at) {
            d.signature_hint = format!("{name} at line {}", d.start_line);
            // The member's attributes (`[Inject]`) are the member's.
            d.attributes.clear();
        }
    }

    /// `private Repo _repo;` and `public Repo Repo { get; }` in the body
    /// of the type `node`: each typed field and property, as a
    /// `this.<name>` local type of each of the type's own members (see
    /// `super::record_member_fields`), so `this._repo.Find()`,
    /// `this.Repo.Find()` and a bare `_repo.Find()` or `Repo.Find()` no
    /// local or parameter binds are typed by the member of the calling
    /// type.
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
        for decl in body.named_children(&mut c) {
            match decl.kind() {
                "field_declaration" => {
                    let mut dc = decl.walk();
                    let Some(var) = decl
                        .named_children(&mut dc)
                        .find(|n| n.kind() == "variable_declaration")
                    else {
                        continue;
                    };
                    let Some(ty) = var
                        .child_by_field_name("type")
                        .and_then(|t| super::field_type("csharp", self.text(t), &params))
                    else {
                        continue;
                    };
                    let mut vc = var.walk();
                    for d in var
                        .named_children(&mut vc)
                        .filter(|n| n.kind() == "variable_declarator")
                    {
                        if let Some(n) = d.child_by_field_name("name") {
                            fields.push((self.text(n).to_string(), ty.clone()));
                        }
                    }
                }
                // An explicit interface implementation (`Repo I.Repo`) is
                // reached only through the interface.
                "property_declaration"
                    if !decl
                        .children(&mut decl.walk())
                        .any(|k| k.kind() == "explicit_interface_specifier") =>
                {
                    if let (Some(n), Some(ty)) = (
                        decl.child_by_field_name("name"),
                        decl.child_by_field_name("type").and_then(|t| {
                            super::field_type("csharp", self.text(t), &params)
                        }),
                    ) {
                        fields.push((self.text(n).to_string(), ty));
                    }
                }
                _ => {}
            }
        }
        let owner = self
            .scope
            .iter()
            .map(|s| s.name())
            .collect::<Vec<_>>()
            .join(".");
        super::record_member_fields(
            self.facts,
            self.source,
            first_def,
            &owner,
            ".",
            "this.",
            &fields,
        );
    }

    /// The variable a construct other than a declaration statement binds
    /// with a written type: `foreach (T x in xs)`, `is T x`, `catch (T e)`,
    /// `out T x`, `using (T x = …)`.
    fn record_bound_type(&mut self, node: Node) {
        let name = if node.kind() == "foreach_statement" {
            node.child_by_field_name("left")
        } else {
            node.child_by_field_name("name")
        };
        let ty = node
            .child_by_field_name("type")
            .and_then(|t| super::field_type("csharp", self.text(t), &[]));
        if let (Some(name), Some(type_name)) = (name, ty)
            && name.kind() == "identifier"
        {
            self.facts.local_types.push(cgg_core::LocalType {
                var_name: self.text(name).to_string(),
                type_name,
                scope_byte: node.start_byte() as u32,
                type_module: String::new(),
            });
        }
    }

    fn record_local_type(&mut self, node: Node) {
        // local_declaration_statement -> variable_declaration -> type + variable_declarator
        let var_decl = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "variable_declaration");
        let Some(var_decl) = var_decl else { return };

        // Check if explicit type or implicit (var)
        let mut children = var_decl.walk();
        let type_node = var_decl.children(&mut children).find(|c| {
            c.kind() == "identifier"
                || c.kind() == "qualified_name"
                || c.kind() == "generic_name"
                || c.kind() == "implicit_type"
                || c.kind() == "nullable_type"
                || c.kind() == "array_type"
        });
        let Some(mut type_node) = type_node else {
            return;
        };
        // `Foo? x` is a `Foo` for every call made on it (`x?.M()`).
        if type_node.kind() == "nullable_type" {
            match type_node
                .child_by_field_name("type")
                .or_else(|| type_node.named_child(0))
            {
                Some(inner) => type_node = inner,
                None => return,
            }
        }

        let declarator = var_decl
            .children(&mut var_decl.walk())
            .find(|c| c.kind() == "variable_declarator");
        let Some(declarator) = declarator else { return };
        let var_name = declarator
            .children(&mut declarator.walk())
            .find(|c| c.kind() == "identifier")
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        if var_name.is_empty() {
            return;
        }

        if type_node.kind() == "implicit_type" {
            // `var x = Make()`: the bare call's result, recorded as `Make()`
            // for type propagation to read the callee's declared return
            // type. A generic `Make<T>()` is recorded under its bare name.
            let call = declarator
                .children(&mut declarator.walk())
                .find(|c| c.kind() == "invocation_expression");
            if let Some(callee) = call
                .and_then(|c| c.child_by_field_name("function"))
                .and_then(|f| match f.kind() {
                    "identifier" => Some(f),
                    "generic_name" => f.named_child(0),
                    _ => None,
                })
            {
                self.facts.local_types.push(cgg_core::LocalType {
                    var_name,
                    type_name: format!("{}()", self.text(callee)),
                    scope_byte: node.start_byte() as u32,
                    type_module: String::new(),
                });
                return;
            }
            // `var xs = new Foo[3]`: an array, whose methods are not `Foo`'s.
            let array = declarator
                .children(&mut declarator.walk())
                .find(|c| c.kind() == "array_creation_expression")
                .and_then(|a| a.child_by_field_name("type"))
                .and_then(|t| super::field_type("csharp", self.text(t), &[]));
            if let Some(type_name) = array {
                self.facts.local_types.push(cgg_core::LocalType {
                    var_name,
                    type_name,
                    scope_byte: node.start_byte() as u32,
                    type_module: String::new(),
                });
                return;
            }
            // `var x = new Foo(...)` — infer type from object_creation_expression
            let new_expr = declarator
                .children(&mut declarator.walk())
                .find(|c| c.kind() == "object_creation_expression");
            if let Some(new_expr) = new_expr {
                let type_id = new_expr
                    .child_by_field_name("type")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if !type_id.is_empty() && type_id.starts_with(char::is_uppercase) {
                    self.facts.local_types.push(cgg_core::LocalType {
                        var_name,
                        type_name: type_id,
                        scope_byte: node.start_byte() as u32,
                        type_module: String::new(),
                    });
                }
            }
        } else {
            // Explicit type: `Service svc = ...`
            let type_name = self.text(type_node).to_string();
            if type_name.starts_with(char::is_uppercase) || type_name.ends_with(']') {
                self.facts.local_types.push(cgg_core::LocalType {
                    var_name,
                    type_name,
                    scope_byte: node.start_byte() as u32,
                    type_module: String::new(),
                });
            }
        }
    }

    fn record_using(&mut self, node: Node) {
        let Some(using) = crate::cs_project::Using::parse(self.text(node)) else {
            return;
        };
        self.facts.imports.push(ImportRecord {
            scope: cs_using_scope(node),
            kind: using.kind().into(),
            path: using.path,
            alias: using.alias,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
        });
    }

    /// The value expressions of a value-position node, as listed on the
    /// match arm in `walk`.
    fn record_method_groups(&mut self, node: Node) {
        let values: Vec<Node> = match node.kind() {
            "assignment_expression" => {
                node.child_by_field_name("right").into_iter().collect()
            }
            "argument" | "variable_declarator" => {
                // The `name` field (`name: value`, the declared variable)
                // is a label, not a value.
                let label = node.child_by_field_name("name").map(|n| n.id());
                let mut c = node.walk();
                node.named_children(&mut c)
                    .filter(|n| Some(n.id()) != label)
                    .collect()
            }
            // `[F, G]`: each element wraps its expression
            // (`expression_element`); a spread (`..xs`) is a collection,
            // never a method group.
            "collection_expression" => {
                let mut c = node.walk();
                node.named_children(&mut c)
                    .flat_map(|e| {
                        let el = if e.kind() == "collection_element" {
                            e.named_child(0).unwrap_or(e)
                        } else {
                            e
                        };
                        match el.kind() {
                            "expression_element" => el.named_child(0),
                            "spread_element" => None,
                            _ => Some(el),
                        }
                    })
                    .collect()
            }
            _ => {
                let mut c = node.walk();
                node.named_children(&mut c).collect()
            }
        };
        let in_argument = node.kind() == "argument";
        for v in values {
            self.record_method_group(v, 0, in_argument);
        }
    }

    /// A method group: a name or member access in a value position,
    /// recorded as the call through that receiver it would be if invoked
    /// and marked [`RefRecord::value_ref`]. The resolver binds it only
    /// where a callable of that name exists, so a variable, field or
    /// property in the same position costs nothing.
    fn record_method_group(&mut self, v: Node, depth: u8, in_argument: bool) {
        let (name_node, recv) = match v.kind() {
            "identifier" => (v, String::new()),
            "member_access_expression" => {
                let (Some(expr), Some(name)) = (
                    v.child_by_field_name("expression"),
                    v.child_by_field_name("name"),
                ) else {
                    return;
                };
                if name.kind() != "identifier" {
                    return;
                }
                // Through `this`, `base` or a type (`Program.Handler`,
                // `Ns.Type.Handler`): a method group. Through a variable,
                // field or call (`value.Value`, `x.Name`) it is a
                // property read far more often than a method group, and
                // the receiver's type is rarely known, so resolving it
                // would bind an unrelated same-named method.
                let recv = match expr.kind() {
                    "base" => "super".to_string(),
                    "this" => "this".to_string(),
                    "identifier" | "qualified_name" | "generic_name"
                        if self
                            .text(expr)
                            .starts_with(|c: char| c.is_ascii_uppercase()) =>
                    {
                        self.text(expr).to_string()
                    }
                    "member_access_expression"
                        if self.text(expr).split('.').all(|seg| {
                            seg.starts_with(|c: char| c.is_ascii_uppercase())
                        }) =>
                    {
                        self.text(expr).to_string()
                    }
                    // Through a field, parameter or local (`_svc.M`,
                    // `svc.M`, `this._svc.M`), only as a call argument:
                    // `AIFunctionFactory.Create(_clock.Now)` hands the
                    // method over. Recorded with the variable as its
                    // receiver, so it binds only where that variable's
                    // declared type finds a method of the name; an untyped
                    // one is never fanned out by name (`cross_file`), so a
                    // property read in the same place binds nothing.
                    "identifier" | "member_access_expression"
                        if in_argument && self.is_variable_path(expr) =>
                    {
                        let r = self.shaped_receiver(expr).0;
                        match r.strip_prefix("this.") {
                            Some(field) => field.to_string(),
                            None => r,
                        }
                    }
                    _ => return,
                };
                (name, recv)
            }
            // `(Del) F`: a cast of a method group to a delegate type.
            "cast_expression" if depth < 4 => {
                if let Some(val) = v.child_by_field_name("value") {
                    self.record_method_group(val, depth + 1, in_argument);
                }
                return;
            }
            // `c ? F : G`, `(F)`: the branches are the values.
            "conditional_expression" | "parenthesized_expression" if depth < 4 => {
                let parts: Vec<Node> = if v.kind() == "conditional_expression" {
                    ["consequence", "alternative"]
                        .iter()
                        .filter_map(|f| v.child_by_field_name(f))
                        .collect()
                } else {
                    let mut c = v.walk();
                    v.named_children(&mut c).collect()
                };
                for p in parts {
                    self.record_method_group(p, depth + 1, in_argument);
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

    /// A receiver that names a variable: a lowercase or `_` identifier
    /// (`svc`, `_svc`), or one member of `this` (`this._svc`).
    fn is_variable_path(&self, expr: Node) -> bool {
        let var = |t: &str| {
            t.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
                && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        };
        let t = self.text(expr);
        match expr.kind() {
            "identifier" => var(t),
            "member_access_expression" => t.strip_prefix("this.").is_some_and(var),
            _ => false,
        }
    }

    /// A call of type `ty`'s constructor at `node`: the constructor is
    /// named after the type, and looked up on it as a typed receiver.
    fn push_construction(&mut self, node: Node, ty: &str) {
        let name = crate::receiver::type_simple_name(ty);
        if name.is_empty() {
            return;
        }
        self.facts.references.push(RefRecord {
            name: name.to_string(),
            receiver_hint: ty.to_string(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            typed_receiver: true,
            arity: argument_count(node),
            ..Default::default()
        });
    }

    /// `: this(…)` calls one of the class's own constructors; `: base(…)`
    /// one of its base class's, recorded as the `super` call it is so
    /// the base chain resolves it. The base class is the first type in
    /// the base list; a list naming only interfaces makes no call.
    fn record_constructor_initializer(&mut self, ctor: Node) {
        let Some(init) = ctor
            .named_children(&mut ctor.walk())
            .find(|c| c.kind() == "constructor_initializer")
        else {
            return;
        };
        let Some(kw) = init
            .children(&mut init.walk())
            .find(|c| matches!(c.kind(), "this" | "base"))
        else {
            return;
        };
        let (name, receiver_hint, typed_receiver) = if kw.kind() == "this" {
            let Some(own) = self.scope.iter().rev().find_map(|s| match s {
                Scope::Type(t) => Some(t.clone()),
                Scope::Namespace(_) => None,
            }) else {
                return;
            };
            (own.clone(), own, true)
        } else {
            let Some(base) = self.bases.last().and_then(|b| b.first()) else {
                return;
            };
            let name = crate::receiver::type_simple_name(base).to_string();
            (name, "super".to_string(), false)
        };
        if name.is_empty() {
            return;
        }
        self.facts.references.push(RefRecord {
            name,
            receiver_hint,
            site_line: (init.start_position().row as u32) + 1,
            site_byte: init.start_byte() as u32,
            typed_receiver,
            arity: argument_count(init),
            // A constructor never delegates to itself.
            not_def: Some(ctor.start_byte() as u32),
            ..Default::default()
        });
    }

    fn ref_from_invoke(&mut self, node: Node) -> Option<RefRecord> {
        let func = node.child_by_field_name("function")?;
        let (name, recv) = match func.kind() {
            "identifier" => (self.text(func).to_string(), (String::new(), false)),
            "member_access_expression" => {
                let expr = func.child_by_field_name("expression")?;
                let name = func.child_by_field_name("name")?;
                // `base.M()` is C#'s `super.m()`: the caller's base types,
                // never the caller's own class. Spelled the way every
                // other language spells it so the resolver's base-chain
                // reading applies.
                let recv = if expr.kind() == "base" {
                    ("super".to_string(), false)
                } else {
                    // `new Alpha().Run()`, `((Alpha)o).Run()`, `(o as
                    // Alpha).Run()`: the receiver is an `Alpha`, so the
                    // call is looked up on that type and up its bases, as
                    // a call through a variable of that type would be.
                    // `(x).Run()` / `(await t).Run()` are `x` / `t`.
                    self.shaped_receiver(expr)
                };
                (self.callee_name(name), recv)
            }
            // `Foo<T>()`: the name without its type arguments.
            "generic_name" => (self.callee_name(func), (String::new(), false)),
            // `x?.M()`: the null-conditional form of `x.M()`. The binding
            // (`.M`) names the method; the condition is the receiver.
            "conditional_access_expression" => {
                let cond = func.child_by_field_name("condition")?;
                let binding = func
                    .named_children(&mut func.walk())
                    .find(|c| c.kind() == "member_binding_expression")?;
                let name = binding.child_by_field_name("name")?;
                (self.callee_name(name), self.shaped_receiver(cond))
            }
            _ => return None,
        };
        let (recv, typed_receiver) = recv;
        if name.is_empty() {
            return None;
        }
        let site_line = (node.start_position().row as u32) + 1;
        Some(RefRecord {
            name,
            receiver_hint: recv,
            site_line,
            site_byte: node.start_byte() as u32,
            typed_receiver,
            // Named arguments still count one each; `params` and optional
            // parameters are the resolver's (`accepts_arity`).
            arity: argument_count(node),
            ..Default::default()
        })
    }
}

impl Walker<'_> {
    /// A receiver read through its shape (`crate::receiver`): the type a
    /// cast or construction names, flagged as a type, or the text of the
    /// value inside parentheses, `await` and `!`.
    fn shaped_receiver(&self, expr: Node) -> (String, bool) {
        let p = crate::receiver::peel("csharp", expr, self.source);
        match p.type_name() {
            Some(t) => (t, true),
            None => (self.receiver_text(p.node), false),
        }
    }

    /// The written name of a callee, without explicit type arguments:
    /// `M<string>` is a call of `M`. Read from the tree (`generic_name`'s
    /// identifier), so a name that legitimately contains no type
    /// arguments is returned as written.
    fn callee_name(&self, n: Node) -> String {
        match n.kind() {
            "generic_name" => n
                .children(&mut n.walk())
                .find(|c| c.kind() == "identifier")
                .map(|c| self.text(c).to_string())
                .unwrap_or_default(),
            _ => self.text(n).to_string(),
        }
    }

    /// A receiver expression's text, with a null-conditional member read
    /// (`x?.y`) spelled as the plain member read (`x.y`) it is when `x`
    /// is not null. Rebuilt from the tree's condition and binding, so
    /// no other text is rewritten.
    fn receiver_text(&self, expr: Node) -> String {
        if expr.kind() == "conditional_access_expression"
            && let Some(cond) = expr.child_by_field_name("condition")
            && let Some(binding) = expr
                .named_children(&mut expr.walk())
                .find(|c| c.kind() == "member_binding_expression")
            && let Some(name) = binding.child_by_field_name("name")
        {
            return format!("{}.{}", self.receiver_text(cond), self.callee_name(name));
        }
        self.text(expr).to_string()
    }
}

/// The argument count of a construction or constructor initializer,
/// which picks among the constructor's overloads.
fn argument_count(n: Node) -> Option<u32> {
    n.child_by_field_name("arguments")
        .or_else(|| {
            n.named_children(&mut n.walk())
                .find(|c| c.kind() == "argument_list")
        })
        .map(super::arg_count)
}

fn line_range(n: Node) -> (u32, u32) {
    let s = (n.start_position().row as u32) + 1;
    let e = (n.end_position().row as u32) + 1;
    (s, e)
}

/// Does this declaration carry the modifier keyword `kw`?
///
/// Each `modifier` child wraps one keyword token; matching the token
/// rather than the text means an attribute argument
/// (`[Obsolete("x")] public void F()`) can neither fake a modifier nor
/// hide one.
/// Attribute on a `partial` method part; see
/// `cgg_core::PARTIAL_DECLARATION`.
use cgg_core::PARTIAL_DECLARATION;

/// A C# 14 extension block (`extension<T>(IEnumerable<T> source) { … }`
/// inside a static class): its members are extension members of the
/// receiver type, which the compiler lowers to static methods taking the
/// receiver as a first `this` parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ExtensionBlock {
    /// Byte of the `extension` keyword.
    at: usize,
    /// End of the receiver's `)`.
    params_end: usize,
    /// The block's own type parameters as written between `<` and `>`
    /// (`T`, `K, V`), empty for none.
    type_params: String,
    /// The receiver as written (`Widget w`, `Widget`, `IEnumerable<T>
    /// source`), its `ref`/`in`/`scoped` modifiers dropped.
    receiver: String,
}

impl ExtensionBlock {
    /// A member's signature written as the static method the compiler
    /// lowers it to: `public void Grow()` in `extension(Widget w)` is
    /// `public void Grow(this Widget w)`, and a block's type parameters
    /// join the method's (`T First<T>(this IEnumerable<T> source)`). Step
    /// 4d of the resolver binds a call on a receiver typed `Widget` to it,
    /// and the arity rules read the `this` parameter as the receiver.
    fn method_signature(&self, sig: &str) -> String {
        let mut depth = 0i32;
        let Some(open) = sig.char_indices().find_map(|(i, c)| {
            match c {
                '<' | '[' => depth += 1,
                '>' | ']' => depth -= 1,
                '(' if depth <= 0 => return Some(i),
                _ => {}
            }
            None
        }) else {
            return sig.to_string();
        };
        let head = sig[..open].trim_end();
        let rest = &sig[open + 1..];
        let head = if self.type_params.is_empty() {
            head.to_string()
        } else if let Some(h) = head.strip_suffix('>') {
            format!("{h}, {}>", self.type_params)
        } else {
            format!("{head}<{}>", self.type_params)
        };
        let sep = if rest.trim_start().starts_with(')') {
            ""
        } else {
            ", "
        };
        format!("{head}(this {}{sep}{rest}", self.receiver)
    }
}

/// The C# 14 extension blocks of `source`: an `extension` keyword at
/// member position (after `{`, `}` or `;`), optional type parameters, one
/// parenthesized receiver, optional `where` clauses and the block's `{`.
/// The grammar predates them and reads one as a constructor named
/// `extension` whose body swallows (or spills) the members.
fn extension_blocks(source: &[u8]) -> Vec<ExtensionBlock> {
    const KW: &[u8] = b"extension";
    let mut out = Vec::new();
    if !source.windows(KW.len()).any(|w| w == KW) {
        return out;
    }
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'@';
    let skip_ws = |mut i: usize| {
        while i < source.len() && source[i].is_ascii_whitespace() {
            i += 1;
        }
        i
    };
    // The index just after the bracket closing the one at `i`.
    let close = |i: usize, o: u8, c: u8| {
        let mut depth = 0i32;
        let mut j = i;
        while j < source.len() {
            if source[j] == o {
                depth += 1;
            } else if source[j] == c {
                depth -= 1;
                if depth == 0 {
                    return Some(j + 1);
                }
            } else if matches!(source[j], b'{' | b'}' | b';') {
                return None;
            }
            j += 1;
        }
        None
    };
    let mut from = 0usize;
    while let Some(off) = source[from..].windows(KW.len()).position(|w| w == KW) {
        let at = from + off;
        from = at + KW.len();
        if at > 0 && word(source[at - 1]) {
            continue;
        }
        if source.get(at + KW.len()).is_some_and(|&b| word(b)) {
            continue;
        }
        // Member position: the previous non-blank byte ends a member or
        // opens a body.
        let prev = source[..at]
            .iter()
            .rev()
            .find(|b| !b.is_ascii_whitespace())
            .copied();
        if !matches!(prev, Some(b'{' | b'}' | b';')) {
            continue;
        }
        let mut i = skip_ws(at + KW.len());
        let mut type_params = String::new();
        if source.get(i) == Some(&b'<') {
            let Some(end) = close(i, b'<', b'>') else {
                continue;
            };
            type_params = String::from_utf8_lossy(&source[i + 1..end - 1])
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            i = skip_ws(end);
        }
        if source.get(i) != Some(&b'(') {
            continue;
        }
        let Some(params_end) = close(i, b'(', b')') else {
            continue;
        };
        let inner = String::from_utf8_lossy(&source[i + 1..params_end - 1]);
        let mut receiver = inner.split_whitespace().collect::<Vec<_>>().join(" ");
        // Attribute sections on the receiver (`[NotNullWhen(true)] T1 t1`).
        while receiver.starts_with('[') {
            let mut depth = 0i32;
            let Some(end) = receiver.char_indices().find_map(|(k, c)| {
                match c {
                    '[' => depth += 1,
                    ']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(k + 1);
                        }
                    }
                    _ => {}
                }
                None
            }) else {
                break;
            };
            receiver = receiver[end..].trim_start().to_string();
        }
        for m in ["scoped ", "ref readonly ", "ref ", "in ", "readonly "] {
            if let Some(r) = receiver.strip_prefix(m) {
                receiver = r.to_string();
            }
        }
        // One receiver parameter: no comma outside its type arguments.
        let mut angle = 0i32;
        let several = receiver.chars().any(|c| {
            match c {
                '<' | '(' | '[' => angle += 1,
                '>' | ')' | ']' => angle -= 1,
                ',' if angle == 0 => return true,
                _ => {}
            }
            false
        });
        if receiver.is_empty() || several {
            continue;
        }
        // `where` clauses, then the body.
        let mut j = skip_ws(params_end);
        if source[j..].starts_with(b"where") {
            while j < source.len() && !matches!(source[j], b'{' | b';' | b'}') {
                j += 1;
            }
        }
        if source.get(j) != Some(&b'{') {
            continue;
        }
        out.push(ExtensionBlock {
            at,
            params_end,
            type_params,
            receiver,
        });
    }
    out
}

/// `source` with each extension block's header written as a nested type
/// the grammar reads (`extension<T>(IEnumerable<T> s)` becomes `class
/// Ext<T>` and blanks), every byte offset and line unchanged.
fn rewrite_extension_blocks(source: &[u8], blocks: &[ExtensionBlock]) -> Vec<u8> {
    let mut out = source.to_vec();
    for b in blocks {
        out[b.at..b.at + 9].copy_from_slice(b"class Ext");
        // The receiver: from its `(` (type parameters hold none) to `)`.
        let open = source[b.at + 9..b.params_end]
            .iter()
            .position(|&c| c == b'(')
            .map_or(b.params_end, |p| b.at + 9 + p);
        for c in &mut out[open..b.params_end] {
            if *c != b'\n' && *c != b'\r' {
                *c = b' ';
            }
        }
    }
    out
}

fn has_modifier(node: Node, kw: &str) -> bool {
    node.children(&mut node.walk())
        .filter(|c| c.kind() == "modifier")
        .any(|m| m.children(&mut m.walk()).any(|t| t.kind() == kw))
}

/// Project the declaration's access modifiers onto the shared
/// vocabulary. The *absent* case is the interesting one and differs per
/// language — and, in C#, per enclosing declaration — which is exactly
/// why this normalization belongs in the plugin.
///
/// Read from the `modifier` nodes. It used to be read from the signature
/// text cut at the first `(`, which an attribute argument ends early:
/// `[Obsolete("x")] public void F()` read as private, and so as
/// corroborated dead code.
fn csharp_vis(node: Node) -> cgg_core::Vis {
    // `protected internal` and `private protected` both reach subtypes,
    // so `protected` wins over the keyword it is combined with.
    if has_modifier(node, "public") {
        return cgg_core::Vis::Public;
    }
    if has_modifier(node, "protected") {
        return cgg_core::Vis::Protected;
    }
    if has_modifier(node, "private") {
        return cgg_core::Vis::Private;
    }
    if has_modifier(node, "internal") {
        return cgg_core::Vis::Internal;
    }
    let parent = node.parent();
    match parent.map(|p| p.kind()) {
        // An accessor without its own modifier has the accessibility of
        // the property, indexer or event that declares it
        // (`accessor_list` → declaration).
        Some("accessor_list") => parent
            .and_then(|l| l.parent())
            .map(csharp_vis)
            .unwrap_or(cgg_core::Vis::Private),
        // Interface members are public unless they say otherwise (C# 8
        // lets a default-implemented member be `private`/`protected`,
        // handled above). Only the interface's own body counts; a type
        // nested inside it has a body of its own.
        Some("declaration_list")
            if parent
                .and_then(|l| l.parent())
                .is_some_and(|d| d.kind() == "interface_declaration") =>
        {
            cgg_core::Vis::Public
        }
        // Class, struct and record members default to private, and so
        // do declarations that cannot carry an access modifier at all:
        // local functions, static constructors, finalizers, and explicit
        // interface implementations (`void IFoo.Bar()`), which are
        // reachable only through the interface.
        _ => cgg_core::Vis::Private,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_c_sharp::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        CSharpPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.cs"),
            &tree,
            src.as_bytes(),
        )
    }

    fn extract_refs(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_c_sharp::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        CSharpPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(true),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.cs"),
            &tree,
            src.as_bytes(),
        )
    }

    fn extract_parsed(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_c_sharp::LANGUAGE.into())
            .unwrap();
        let path = PathBuf::from("/tmp/__cgg_test__/x.cs");
        let rewritten = CSharpPlugin.parse_source(&path, src.as_bytes());
        let tree = p
            .parse(rewritten.as_deref().unwrap_or(src.as_bytes()), None)
            .unwrap();
        CSharpPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &path,
            &tree,
            src.as_bytes(),
        )
    }

    /// C# 14 extension blocks: each member is an extension method of the
    /// receiver, named under the static class and written as the static
    /// method the compiler lowers it to; nothing is a constructor named
    /// `extension`, and the class keeps its other members.
    #[test]
    fn extension_blocks_are_extension_methods() {
        let src = "namespace N;\n\
                   public static class Ext\n{\n\
                   private static readonly int[] _x = [1];\n\
                   extension(Widget w)\n    {\n\
                   /// <summary>doc</summary>\n\
                   public bool IsBig => w.Size > 10;\n\
                   public void Grow() { w.Resize(2); }\n\
                   public int Twice(int n) => n * 2;\n    }\n\
                   extension(Widget)\n    {\n\
                   public static Widget Make() { return new Widget(); }\n    }\n\
                   extension<T>([NotNullWhen(true)] IList<T> items) where T : class\n    {\n\
                   public T First() => items[0];\n\
                   public U Map<U>(U u) => u;\n    }\n\
                   public static void Classic(this Widget w) { }\n\
                   static void Body() { extension(1); }\n}\n";
        let f = extract_parsed(src);
        let sig = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == n)
                .map(|d| {
                    (
                        d.qualified_name.clone(),
                        d.signature_hint.clone(),
                        d.variant,
                    )
                })
                .unwrap_or_else(|| panic!("{n}: {:?}", f.definitions))
        };
        assert!(
            !f.definitions.iter().any(|d| d.simple_name == "extension"),
            "{:?}",
            f.definitions
        );
        assert_eq!(sig("Grow").0, "Ext.Grow");
        assert_eq!(sig("Grow").1, "public void Grow(this Widget w)");
        assert_eq!(sig("Grow").2, DefVariant::InherentMethod);
        assert!(
            sig("Twice")
                .1
                .starts_with("public int Twice(this Widget w, int n) =>")
        );
        assert_eq!(sig("Make").1, "public static Widget Make(this Widget)");
        assert!(
            sig("First")
                .1
                .starts_with("public T First<T>(this IList<T> items) =>")
        );
        assert!(
            sig("Map")
                .1
                .starts_with("public U Map<U, T>(this IList<T> items, U u) =>")
        );
        assert_eq!(
            sig("Classic").1,
            "public static void Classic(this Widget w)"
        );
        assert_eq!(sig("Body").0, "Ext.Body");
        assert!(
            !f.classes.iter().any(|c| c.class_qn.contains("Ext.")),
            "{:?}",
            f.classes
        );
        // The receiver's members are called through it.
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "Resize" && r.receiver_hint == "w")
        );
        // A call named `extension` in a body is no block.
        assert!(f.references.iter().any(|r| r.name == "extension"));
    }

    #[test]
    fn a_nullable_local_is_typed_as_its_type() {
        let f = extract(
            "class M { void F() { Foo? a = null; Pt? b = null; int? n = null; Foo c = null; } }",
        );
        let ty = |v: &str| {
            f.local_types
                .iter()
                .find(|l| l.var_name == v)
                .map(|l| l.type_name.clone())
        };
        assert_eq!(ty("a").as_deref(), Some("Foo"));
        assert_eq!(ty("b").as_deref(), Some("Pt"));
        assert_eq!(ty("c").as_deref(), Some("Foo"));
        // Near miss: a nullable primitive is no class.
        assert_eq!(ty("n"), None);
    }

    /// B3: a method group in a value position is recorded through its
    /// receiver; an invoked member and a declared variable's name are not.
    #[test]
    fn conditional_compilation_split_code_is_reparsed() {
        // `#if` in an else-if chain and `#if`/`#else` method headers: the
        // grammar reads a callable named `if`, or two headers; blanking
        // the directives (and, if needed, all but the first branch) gives
        // the code one configuration compiles.
        let src = "namespace N {\n  public class D {\n    public bool Has(int k)\n    {\n        if (a) { return Foo(k); }\n#if X\n        else if (b) { return Bar(k); }\n#endif\n        else { return Baz(k); }\n    }\n#if ASYNC\n    public async Task<int> Load()\n#else\n    public int Load()\n#endif\n    {\n      return Foo(1);\n    }\n  }\n}\n";
        let f = extract(src);
        let qns: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(qns, vec!["N.D.Has", "N.D.Load"], "{qns:?}");
        let has = &f.definitions[0];
        let bar = f.references.iter().find(|r| r.name == "Bar").unwrap();
        assert!(has.start_byte <= bar.site_byte && bar.site_byte < has.end_byte);
        // Byte offsets are the original file's.
        let load = &f.definitions[1];
        assert_eq!(load.start_line, 12);
    }

    #[test]
    fn construction_receivers_name_their_type_and_partial_methods_are_marked() {
        let f = extract(
            "class U { void G() { new Alpha().Run(); new N.Box<int>(1).Get(); (new Beta()).Go(); x.Run(); } }\npartial class P { partial void OnLoaded(); void M() {} }\n",
        );
        let recv = |n: &str| {
            f.references
                .iter()
                .find(|r| r.name == n)
                .map(|r| r.receiver_hint.clone())
                .unwrap()
        };
        assert_eq!(recv("Run"), "Alpha");
        assert_eq!(recv("Get"), "N.Box");
        assert_eq!(recv("Go"), "Beta");
        let partial = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == n)
                .unwrap()
                .attributes
                .iter()
                .any(|a| a == cgg_core::PARTIAL_DECLARATION)
        };
        assert!(partial("OnLoaded"));
        assert!(!partial("M"));
    }

    #[test]
    fn method_groups_are_value_refs() {
        let src = "class P { event System.EventHandler E; void Run(int[] xs) {\n\
            xs.Select(Double); E += OnE; var h = new System.EventHandler(this.OnO);\n\
            System.Func<int,int> f = Triple; Log(nameof(Named)); System.Action a = P.S;\n\
            E -= c ? OnA : OnB; Go(base.Up); Call(); Agg((Del) Local); } }";
        let f = extract_refs(src);
        let got: Vec<(String, String)> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.receiver_hint.clone(), r.name.clone()))
            .collect();
        let want: Vec<(String, String)> = [
            ("", "Double"),
            ("", "OnE"),
            ("", "Named"),
            ("this", "OnO"),
            ("", "Triple"),
            ("P", "S"),
            ("", "OnA"),
            ("", "OnB"),
            ("super", "Up"),
            ("", "Local"),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let mut got_sorted = got.clone();
        got_sorted.sort();
        let mut want_sorted = want;
        want_sorted.sort();
        assert_eq!(got_sorted, want_sorted, "got {got:?}");
        // The declared names `h`, `f`, `a` are not values.
        assert!(!got.iter().any(|(_, n)| n == "h" || n == "f" || n == "a"));
    }

    /// A C# 12 collection expression holds method groups as an array
    /// initializer does (`Tools = [GetWeather]`, `Register([Ping, P.S])`);
    /// a spread (`..xs`) is a collection, and a call in one is a call.
    #[test]
    fn collection_expression_elements_are_value_refs() {
        let f = extract_refs(
            "class P { void Run(int[] xs) { Tools = [GetWeather, this.Now]; Register([Ping, P.S, ..xs, Make()]); Use(new[] { Old }); } }",
        );
        let mut got: Vec<(&str, &str)> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.receiver_hint.as_str(), r.name.as_str()))
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("", "GetWeather"),
                ("", "Old"),
                ("", "Ping"),
                ("P", "S"),
                ("this", "Now"),
            ],
            "{got:?}"
        );
        // `Make()` is a call, not a value; `xs` is spread, not named.
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "Make" && !r.value_ref)
        );
    }

    /// A member read through a variable is recorded only as a call
    /// argument (`Create(_svc.M)` hands a method group over), with the
    /// variable as its receiver, so it binds only through that variable's
    /// declared type; an initializer or assignment (`var n = x.Name`) is
    /// a property read far more often, and is not recorded.
    #[test]
    fn member_reads_through_a_variable_are_not_method_groups() {
        let f = extract_refs(
            "class P { void Run(J value, K x) { Use(value.Value); var n = x.Name; Use(this.H); Use(this._f.G); Use(Other().M); } }",
        );
        let got: Vec<(&str, &str)> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert_eq!(got, vec![("Value", "value"), ("H", "this"), ("G", "_f")]);
    }

    #[test]
    fn method_groups_need_reference_sites() {
        let f = extract("class P { void Run(int[] xs) { xs.Select(Double); } }");
        assert!(f.references.iter().all(|r| !r.value_ref));
    }

    #[test]
    fn method_qualified_name_with_namespace_and_class() {
        let src = r#"
namespace App.Core {
    class Service {
        public void Run() {}
        void Helper() {}
    }
}
"#;
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(names.contains(&"App.Core.Service.Run"), "got: {names:?}");
        assert!(names.contains(&"App.Core.Service.Helper"), "got: {names:?}");
    }

    #[test]
    fn constructor_and_destructor_variants() {
        let src = r#"
class Foo {
    public Foo() {}
    ~Foo() {}
}
"#;
        let f = extract(src);
        let by: std::collections::HashMap<_, _> = f
            .definitions
            .iter()
            .map(|d| (d.simple_name.clone(), d.variant))
            .collect();
        assert_eq!(by["Foo"], DefVariant::Constructor);
        assert_eq!(by["~Foo"], DefVariant::Destructor);
    }

    #[test]
    fn using_directive_captured() {
        let src = "global using static N.T;\nusing System; using Sys = System; using static System.Math;\nclass C {}\n";
        let f = extract(src);
        let usings: Vec<(String, String, String)> = f
            .imports
            .iter()
            .map(|i| (i.kind.clone(), i.path.clone(), i.alias.clone()))
            .collect();
        assert!(usings.contains(&("using".into(), "System".into(), "".into())));
        assert!(usings.contains(&("using".into(), "System".into(), "Sys".into())));
        assert!(usings.contains(&("using-static".into(), "N.T".into(), "".into())));
        assert!(usings.contains(&(
            "using-static".into(),
            "System.Math".into(),
            "".into()
        )));
    }

    #[test]
    fn invocation_references_extracted() {
        let src = r#"
using System;
class Service {
    public void Run() {
        Helper();
        Console.WriteLine("hi");
    }
    void Helper() {}
}
"#;
        let f = extract(src);
        let refs: Vec<&RefRecord> = f.references.iter().collect();
        assert!(
            refs.iter()
                .any(|r| r.name == "Helper" && r.receiver_hint.is_empty()),
            "no bare Helper call: {refs:?}"
        );
        assert!(
            refs.iter()
                .any(|r| r.name == "WriteLine" && r.receiver_hint == "Console"),
            "no Console.WriteLine ref: {refs:?}"
        );
    }

    #[test]
    fn nested_namespaces_join_dots() {
        let src = r#"
namespace A.B.C {
    class T { void M() {} }
}
"#;
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        // `A.B.C` is a qualified_name node; our extractor uses the
        // text of the name field which includes the dots already.
        assert!(names.iter().any(|n| n.ends_with(".T.M")), "got: {names:?}");
        assert!(names.iter().any(|n| n.contains("A.B.C")), "got: {names:?}");
    }

    #[test]
    fn declared_namespaces_are_recorded_in_full() {
        let f = extract(
            "namespace A.B { namespace C { class T { void M() {} } } }\n\
             namespace D { }\n",
        );
        assert_eq!(f.packages, vec!["A.B", "A.B.C", "D"]);
        let scoped =
            extract("namespace Acme.Web;\npublic class App { public void Run() {} }\n");
        assert_eq!(scoped.packages, vec!["Acme.Web"]);
    }

    fn vis_of(f: &FileFacts, qn_suffix: &str) -> cgg_core::Vis {
        f.definitions
            .iter()
            .find(|d| d.qualified_name.ends_with(qn_suffix))
            .unwrap_or_else(|| panic!("{qn_suffix} not extracted"))
            .vis
    }

    #[test]
    fn an_attribute_argument_does_not_hide_the_access_modifier() {
        // FINDINGS B1: the signature was cut at the first `(`, which here
        // is the attribute's, so every modifier after it was lost and the
        // method read as private — corroborated dead code.
        use cgg_core::Vis;
        let f = extract(
            "class X {\n\
             \x20 [Obsolete(\"x\")]\n  public void Pub() {}\n\
             \x20 [Obsolete(\"x\", false)] protected void Prot() {}\n\
             \x20 [Obsolete(\"x\")] internal void Intl() {}\n\
             \x20 [Obsolete(\"x\")] private void Priv() {}\n\
             \x20 [Obsolete(\"x\")] void Dflt() {}\n\
             }\n",
        );
        assert_eq!(vis_of(&f, ".Pub"), Vis::Public);
        assert_eq!(vis_of(&f, ".Prot"), Vis::Protected);
        assert_eq!(vis_of(&f, ".Intl"), Vis::Internal);
        // Near-misses: an explicit `private`, or no modifier at all,
        // behind the same attribute must not change.
        assert_eq!(vis_of(&f, ".Priv"), Vis::Private);
        assert_eq!(vis_of(&f, ".Dflt"), Vis::Private);
    }

    #[test]
    fn modifier_words_outside_modifier_nodes_are_not_modifiers() {
        use cgg_core::Vis;
        let f = extract(
            "class X {\n  void A(string publicId) {}\n  [Named(\"public\")] void B() {}\n}\n",
        );
        assert_eq!(vis_of(&f, ".A"), Vis::Private);
        assert_eq!(vis_of(&f, ".B"), Vis::Private);
    }

    #[test]
    fn combined_access_modifiers_reach_subtypes() {
        use cgg_core::Vis;
        let f = extract(
            "class X {\n  protected internal void A() {}\n  private protected void B() {}\n}\n",
        );
        assert_eq!(vis_of(&f, ".A"), Vis::Protected);
        assert_eq!(vis_of(&f, ".B"), Vis::Protected);
    }

    #[test]
    fn interface_members_without_a_modifier_are_public() {
        use cgg_core::Vis;
        let f = extract(
            "public interface IRepo {\n\
             \x20 void FindAll();\n\
             \x20 [Obsolete(\"x\")] void Annotated();\n\
             \x20 void WithBody() {}\n\
             \x20 private void Helper() {}\n\
             \x20 protected void Hook() {}\n\
             \x20 int Count { get; }\n\
             \x20 class Nested { void Inner() {} }\n\
             }\n",
        );
        assert_eq!(vis_of(&f, "IRepo.FindAll"), Vis::Public);
        assert_eq!(vis_of(&f, "IRepo.Annotated"), Vis::Public);
        assert_eq!(vis_of(&f, "IRepo.WithBody"), Vis::Public);
        assert_eq!(vis_of(&f, "IRepo.get"), Vis::Public);
        // An explicit modifier still wins in an interface.
        assert_eq!(vis_of(&f, "IRepo.Helper"), Vis::Private);
        assert_eq!(vis_of(&f, "IRepo.Hook"), Vis::Protected);
        // Near-miss: a type nested in the interface has class rules.
        assert_eq!(vis_of(&f, "Nested.Inner"), Vis::Private);
    }

    #[test]
    fn class_struct_and_record_members_default_to_private() {
        use cgg_core::Vis;
        let f = extract(
            "class C { void M() {} }\n\
             struct S { void M() {} }\n\
             record R(int X) { void M() {} }\n\
             class Impl : IRepo { void IRepo.FindAll() {} }\n",
        );
        assert_eq!(vis_of(&f, "C.M"), Vis::Private);
        assert_eq!(vis_of(&f, "S.M"), Vis::Private);
        assert_eq!(vis_of(&f, "R.M"), Vis::Private);
        // An explicit interface implementation carries no modifier and
        // keeps its old reading here; dispatch to it is FINDINGS B2.
        assert_eq!(vis_of(&f, "Impl.FindAll"), Vis::Private);
    }

    #[test]
    fn a_lost_namespace_is_read_off_its_line() {
        let read = |t: &str| written_namespace(t.as_bytes());
        assert_eq!(read("using A;\nnamespace N.M\n{\n").as_deref(), Some("N.M"));
        assert_eq!(read("namespace N;\n").as_deref(), Some("N"));
        assert_eq!(read("// namespace N;\nclass C {}\n"), None);
    }

    #[test]
    fn conditional_attributes_are_recorded_from_every_branch() {
        let src = "class C {\n#if A\n[X(\"1\")]\n#elif B\n[Y]\n#else\n[Z, W]\n#endif\n\
                   [V]\nvoid M() { }\n\
                   [V]\n#if A\n#if B\n[X]\n#endif\n[Y]\n#endif\nvoid N() { }\n\
                   void O() { }\n}";
        let f = extract(src);
        let attrs = |name: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == name)
                .map(|d| d.attributes.join(" "))
                .unwrap()
        };
        assert_eq!(attrs("M"), "X(\"1\") Y Z W V");
        assert_eq!(attrs("N"), "V X Y");
        assert_eq!(attrs("O"), "");
    }

    #[test]
    fn an_accessor_takes_its_property_accessibility_unless_it_has_its_own() {
        use cgg_core::Vis;
        let f = extract(
            "class C {\n  public int P { get; private set; }\n  int Q { get; set; }\n}\n",
        );
        let acc = |name: &str, line: u32| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == name && d.start_line == line)
                .unwrap_or_else(|| panic!("{name}@{line}"))
                .vis
        };
        assert_eq!(acc("get", 2), Vis::Public);
        assert_eq!(acc("set", 2), Vis::Private);
        assert_eq!(acc("get", 3), Vis::Private);
    }

    #[test]
    fn base_receiver_reads_as_super_and_overrides_are_marked() {
        let f = extract(
            "namespace N {\n  class W : Ext, IThing {\n    protected override void Paint() { base.Paint(); this.Paint(); }\n    void IThing.Tick() { }\n    void Plain() { }\n  }\n}\n",
        );
        let attrs = |name: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == name)
                .map(|d| d.attributes.clone())
                .unwrap_or_default()
        };
        assert!(attrs("Paint").iter().any(|a| a == "override"));
        assert!(attrs("Tick").iter().any(|a| a == "override"));
        assert!(!attrs("Plain").iter().any(|a| a == "override"));
        let recv: Vec<&str> = f
            .references
            .iter()
            .filter(|r| r.name == "Paint")
            .map(|r| r.receiver_hint.as_str())
            .collect();
        assert_eq!(recv, vec!["super", "this"]);
        assert_eq!(f.classes.len(), 1);
        assert_eq!(f.classes[0].class_qn, "N.W");
        assert_eq!(f.classes[0].base_types, vec!["Ext", "IThing"]);
    }

    /// REGRESSION: a primary constructor's base-constructor arguments
    /// (`class X() : Executor<T>("id")`) made the base no type name.
    #[test]
    fn primary_constructor_base_arguments_keep_the_base() {
        let f = extract(
            "namespace N {\n  class X(string s) : Executor<Msg>(\"id\"), IThing {\n    public void Run() { }\n  }\n}\n",
        );
        assert_eq!(f.classes[0].base_types, vec!["Executor<Msg>", "IThing"]);
        let run = f
            .definitions
            .iter()
            .find(|d| d.simple_name == "Run")
            .unwrap();
        assert_eq!(run.base_types, vec!["Executor<Msg>", "IThing"]);
    }

    /// B5/C1: `a.M<T>()` is a call of `M` (it kept the name `M<string>`
    /// and was screened as external), and `x?.M()` is a call of `M`
    /// through `x` (it was dropped).
    #[test]
    fn generic_member_and_null_conditional_calls() {
        let f = extract(
            "class C {\n  void Caller(B b) {\n    b.M<string>(\"a\");\n    B.S<int>(1);\n    G<int>(2);\n    b?.Plain();\n    b?.M<int>();\n    b?.Child.Run();\n    this.x?.Go();\n  }\n}\n",
        );
        let calls: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        for want in [
            ("M", "b"),
            ("S", "B"),
            ("G", ""),
            ("Plain", "b"),
            ("Run", "b.Child"),
            ("Go", "this.x"),
        ] {
            assert!(calls.contains(&want), "{want:?} missing from {calls:?}");
        }
        assert_eq!(calls.iter().filter(|c| **c == ("M", "b")).count(), 2);
        assert!(!calls.iter().any(|(n, _)| n.contains('<')), "{calls:?}");
    }

    #[test]
    fn constructions_and_constructor_initializers_are_calls() {
        let f = extract(
            "namespace N { class B { public B(int x) {} } \
             class P : B, IThing { public P() : this(1) {} public P(int y) : base(y) {} \
             void M() { var a = new P(); var b = new N.P(2); P c = new(); var o = new { A = 1 }; } } }",
        );
        let refs: Vec<(&str, &str, bool, bool)> = f
            .references
            .iter()
            .map(|r| {
                (
                    r.name.as_str(),
                    r.receiver_hint.as_str(),
                    r.typed_receiver,
                    r.not_def.is_some(),
                )
            })
            .collect();
        // `: this(1)`: the class's own constructor, never itself.
        assert!(refs.contains(&("P", "P", true, true)), "{refs:?}");
        // `: base(y)`: the first base, through the base chain.
        assert!(refs.contains(&("B", "super", false, true)), "{refs:?}");
        // `new P()`, `new N.P(2)` (qualifier kept), `P c = new()`.
        assert_eq!(
            refs.iter()
                .filter(|r| **r == ("P", "P", true, false))
                .count(),
            2,
            "{refs:?}"
        );
        assert!(refs.contains(&("P", "N.P", true, false)), "{refs:?}");
        // An anonymous object is no construction of a named type.
        assert_eq!(f.references.len(), 5, "{refs:?}");
    }

    /// The definitions named `qn` and whether each is tagged `abstract`.
    fn abstract_tags(f: &FileFacts, qn: &str) -> Vec<bool> {
        f.definitions
            .iter()
            .filter(|d| d.qualified_name == qn)
            .map(|d| d.attributes.iter().any(|a| a == "abstract"))
            .collect()
    }

    // WS22 gap 7: a bodiless interface or `abstract` method is a
    // declaration; a default-bodied, expression-bodied, `extern` or
    // `partial` one is not.
    #[test]
    fn bodiless_interface_and_abstract_methods_are_tagged_abstract() {
        let f = extract(
            "interface I { void A(); void B() {} }\n\
             abstract class K { public abstract void C(); int D() => 1; \
             static extern void E(); partial void F(); void G() {} }\n",
        );
        assert_eq!(abstract_tags(&f, "I.A"), vec![true]);
        assert_eq!(abstract_tags(&f, "I.B"), vec![false]);
        assert_eq!(abstract_tags(&f, "K.C"), vec![true]);
        for m in ["K.D", "K.E", "K.F", "K.G"] {
            assert_eq!(abstract_tags(&f, m), vec![false], "{m}");
        }
    }

    /// WS24: a method group named through its type (`Handlers.List`) is a
    /// registrar argument, like a bare `Local`.
    #[test]
    fn a_type_qualified_method_group_is_a_registrar_argument() {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_c_sharp::LANGUAGE.into())
            .unwrap();
        let src = "class P { void M() { app.MapGet(\"/a\", Handlers.List); app.MapGet(\"/b\", Local); } }";
        let tree = p.parse(src, None).unwrap();
        let f = CSharpPlugin.extract(
            &crate::ExtractCtx::plain().for_language("csharp"),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.cs"),
            &tree,
            src.as_bytes(),
        );
        let refs: Vec<(&str, &str)> = f
            .references
            .iter()
            .filter(|r| r.receiver_hint == cgg_core::VALUE_REF_HINT)
            .map(|r| (r.name.as_str(), r.route.as_str()))
            .collect();
        assert_eq!(refs, vec![("List", "/a"), ("Local", "/b")]);
    }
}
