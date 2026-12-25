//! F# plugin — callable extraction.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct FsharpPlugin;

impl LanguagePlugin for FsharpPlugin {
    fn id(&self) -> &'static str {
        "fsharp"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".fs", ".fsi", ".fsx"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_fsharp::LANGUAGE_FSHARP.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "fsharp");
        // `#if` between members or inside a type breaks the grammar's
        // reading of what holds it: re-read a copy with the directives
        // blanked, offsets unchanged (`conditionals`).
        let reparsed = super::conditionals::reparse_without_conditionals(
            tree,
            source,
            &self.ts_language(),
            super::conditionals::FSHARP,
        );
        let (tree, source) = match &reparsed {
            Some((t, s)) => (t, s.as_slice()),
            None => (tree, source),
        };
        let mut w = FsharpWalker {
            source,
            facts: &mut facts,
            scope: Vec::new(),
            bases: Vec::new(),
            reference_sites: ctx.reference_sites,
            modules: Vec::new(),
            type_indents: Vec::new(),
            types: Vec::new(),
            signature_file: path.extension().is_some_and(|e| e == "fsi"),
            layout: tree
                .root_node()
                .has_error()
                .then(|| layout_modules(tree.root_node(), source)),
        };
        w.walk(tree.root_node());
        let layout = w.layout.take().unwrap_or_default();
        let (mut seen, mut row) = (0, 0);
        for (at, path) in layout.opens {
            row += source[seen..at].iter().filter(|b| **b == b'\n').count();
            seen = at;
            w.facts.imports.push(ImportRecord {
                scope: layout_open_scope(&layout.modules, at),
                kind: "open".into(),
                path,
                alias: String::new(),
                site_line: (row as u32) + 1,
                site_byte: at as u32,
            });
        }
        for m in layout.modules {
            if m.auto_open || !m.header {
                w.record_module(m.path.clone(), m.auto_open, (m.start, m.end));
            }
            if m.header && !m.path.is_empty() && !w.facts.packages.contains(&m.path) {
                w.facts.packages.push(m.path);
            }
        }
        if declares_rec(source) {
            facts
                .attributed_containers
                .push(cgg_core::AttributedContainer {
                    start_byte: 0,
                    end_byte: source.len() as u32,
                    attributes: vec![cgg_core::FSHARP_REC_ATTR.to_string()],
                    owner: String::new(),
                });
        }
        drop_implemented_slots(&mut facts.definitions);
        facts
    }
}

/// Whether a file declares a `module rec` or a `namespace rec`.
fn declares_rec(source: &[u8]) -> bool {
    source.split(|b| *b == b'\n').any(|line| {
        let line = line.trim_ascii_start();
        (line.starts_with(b"module ") || line.starts_with(b"namespace "))
            && std::str::from_utf8(line).is_ok_and(|l| {
                l.split_whitespace()
                    .skip(1)
                    .find(|w| !matches!(*w, "private" | "internal" | "public"))
                    == Some("rec")
            })
    })
}

struct FsharpWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// The type an enclosing `inherit Base(…)` names, innermost last.
    bases: Vec<Vec<String>>,
    /// Record functions used as values (`value_ref`):
    /// `crate::ExtractCtx::reference_sites`.
    reference_sites: bool,
    /// The enclosing namespace and modules, outermost first: `A.B` for
    /// `namespace A.B`, `X.Mod` for `module X.Mod`, then each nested
    /// `module Inner =` (WS34).
    modules: Vec<String>,
    /// A `.fsi` file: its members are declared again in the `.fs`.
    signature_file: bool,
    /// In a file with a syntax error, the modules as the text lays them
    /// out ([`layout_modules`]): the tree ends a module at the error and
    /// may lose its header.
    layout: Option<Layout>,
    /// The indentation of the line each type of `scope` starts on: what is
    /// written no deeper is not the type's.
    type_indents: Vec<usize>,
    /// The types declared so far, which a `type T with` extends in place.
    types: Vec<String>,
}

/// What [`layout_modules`] reads.
#[derive(Default)]
struct Layout {
    modules: Vec<LayoutModule>,
    /// Each `open M`: its byte and `M`.
    opens: Vec<(usize, String)>,
}

/// A namespace or module read off the text of a file with a syntax error.
struct LayoutModule {
    /// The full path (`A.B.Inner`).
    path: String,
    start: usize,
    end: usize,
    /// Declared by the file's `namespace`/`module A.B` line, not a nested
    /// `module Inner =`.
    header: bool,
    auto_open: bool,
}

/// The namespaces and modules of a file, read by F#'s offside rule: a
/// `namespace A.B` or `module A.B` line reaches the next such line, and a
/// `module Inner =` line reaches the next line indented no deeper.
/// Comments, strings, `#` directives and `module L = A.B` abbreviations
/// declare none. The `open` lines are read with them.
fn layout_modules(root: Node, source: &[u8]) -> Layout {
    let Ok(text) = std::str::from_utf8(source) else {
        return Layout::default();
    };
    let mut opens: Vec<(usize, String)> = Vec::new();
    let mut out: Vec<LayoutModule> = Vec::new();
    // The open modules: index into `out` and indentation.
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut header: Option<usize> = None;
    let mut auto_open = false;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let mut start = at;
        at += line.len();
        // A byte order mark is no part of the first line.
        let line = match line.strip_prefix('\u{feff}') {
            Some(l) => {
                start = at - l.len();
                l
            }
            None => line,
        };
        let body = line.trim_start();
        let indent = line.len() - body.len();
        let body = body.trim_end();
        if body.is_empty() || body.starts_with(['#']) || body.starts_with("//") {
            continue;
        }
        let from = start + indent;
        let quoted = crate::locals::fsharp_in_text(root, from);
        if quoted {
            continue;
        }
        while let Some(&(m, i)) = open.last() {
            if i < indent {
                break;
            }
            out[m].end = start;
            open.pop();
        }
        // The attributes of the line, and those of the lines above it.
        let mut rest = body;
        while let Some(attrs) = rest.strip_prefix("[<") {
            let Some((list, after)) = attrs.split_once(">]") else {
                break;
            };
            auto_open |= list.split(';').any(is_auto_open);
            rest = after.trim_start();
        }
        if rest.is_empty() {
            continue;
        }
        let auto = std::mem::take(&mut auto_open);
        let Some((keyword, mut rest)) = rest.split_once(' ') else {
            continue;
        };
        rest = rest.trim_start();
        if keyword == "open" {
            let path = rest.strip_prefix("type ").unwrap_or(rest).trim_start();
            let path = path.split([' ', '\t', ';']).next().unwrap_or_default();
            let module_path = path.split('.').all(|s| {
                !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '`'))
            });
            if module_path {
                opens.push((from, path.to_string()));
            }
            continue;
        }
        if !matches!(keyword, "namespace" | "module") {
            continue;
        }
        while let Some((_, after)) = rest
            .split_once(' ')
            .filter(|(w, _)| matches!(*w, "rec" | "private" | "internal" | "public"))
        {
            rest = after.trim_start();
        }
        let len = rest
            .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '\'')))
            .unwrap_or(rest.len());
        let (name, after) = rest.split_at(len);
        let after = after.trim_start();
        let nested = after.strip_prefix('=').map(str::trim_start);
        let plain = |t: &str| {
            t.is_empty()
                || t.starts_with("//")
                || t.starts_with("(*")
                || t.starts_with("begin")
        };
        if name.is_empty() || name.split('.').any(str::is_empty) {
            continue;
        }
        let (parent, is_header) = match (keyword, nested) {
            ("module", Some(block)) if plain(block) => {
                (open.last().map(|(m, _)| *m).or(header), false)
            }
            (_, None) if indent == 0 && plain(after) => (None, true),
            _ => continue,
        };
        let path = match parent.map(|m| out[m].path.as_str()) {
            Some(p) if !p.is_empty() => format!("{p}.{name}"),
            _ => name.to_string(),
        };
        if is_header && let Some(h) = header {
            out[h].end = start;
        }
        out.push(LayoutModule {
            path: if is_header && name == "global" {
                String::new()
            } else {
                path
            },
            start: from,
            end: source.len(),
            header: is_header,
            auto_open: auto,
        });
        let m = out.len() - 1;
        if is_header {
            header = Some(m);
        } else {
            open.push((m, indent));
        }
    }
    Layout {
        modules: out,
        opens,
    }
}

/// Whether an attribute's text is `AutoOpen`, however it is qualified.
fn is_auto_open(attribute: &str) -> bool {
    let name = attribute.split('(').next().unwrap_or(attribute).trim();
    let name = name.rsplit('.').next().unwrap_or(name);
    matches!(name, "AutoOpen" | "AutoOpenAttribute")
}

/// Drops the slot of `abstract M : …` where the same type gives `M` a body
/// (`default this.M() = …`): the body is the member a call reaches.
fn drop_implemented_slots(defs: &mut Vec<DefRecord>) {
    let slot = |d: &DefRecord| {
        d.variant == DefVariant::InherentMethod
            && d.attributes
                .iter()
                .any(|a| a == super::attrs::ABSTRACT_MARKER)
    };
    if !defs.iter().any(slot) {
        return;
    }
    let bodies: std::collections::HashSet<String> = defs
        .iter()
        .filter(|d| !slot(d))
        .map(|d| d.qualified_name.clone())
        .collect();
    defs.retain(|d| !slot(d) || !bodies.contains(&d.qualified_name));
}

/// The span an `open` is in scope in: from the `open` to the end of the
/// nested module (`module Inner =`) holding it, or of its `namespace`
/// when the file declares several (`namespace A … namespace B …`).
/// `None` for an `open` of the file's own module or only namespace,
/// which reaches the rest of the file.
fn fsharp_open_scope(node: Node) -> Option<(u32, u32)> {
    let mut cur = node.parent();
    while let Some(n) = cur {
        match n.kind() {
            "module_defn" => {
                return Some((node.start_byte() as u32, n.end_byte() as u32));
            }
            "namespace" => {
                let parent = n.parent()?;
                let mut c = parent.walk();
                let several = parent
                    .children(&mut c)
                    .filter(|k| k.kind() == "namespace")
                    .nth(1)
                    .is_some();
                return several
                    .then_some((node.start_byte() as u32, n.end_byte() as u32));
            }
            "named_module" => return None,
            _ => {}
        }
        cur = n.parent();
    }
    None
}

/// [`fsharp_open_scope`] of a file read by its layout: the innermost
/// nested module around the `open`, or its header when there are several.
fn layout_open_scope(modules: &[LayoutModule], at: usize) -> Option<(u32, u32)> {
    let holder = modules.iter().rev().find(|m| m.start <= at && at < m.end)?;
    let whole = holder.header && modules.iter().filter(|m| m.header).nth(1).is_none();
    (!whole).then_some((at as u32, holder.end as u32))
}

impl<'a> FsharpWalker<'a> {
    /// A module-level function's qualified name: its module path, then
    /// its name (`A.B.Mod.f`), so `Mod.f` written elsewhere can find it.
    fn module_qn(&self, simple: &str, at: usize) -> String {
        if !self.scope.is_empty() {
            return self.qn(simple);
        }
        match self.module_path(at) {
            p if p.is_empty() => simple.to_string(),
            p => format!("{p}.{simple}"),
        }
    }

    /// The path of the namespace and modules around byte `at`.
    fn module_path(&self, at: usize) -> String {
        match &self.layout {
            // Declared in order, a nested one after what holds it.
            Some(layout) => layout
                .modules
                .iter()
                .rev()
                .find(|m| m.start <= at && at < m.end)
                .map(|m| m.path.clone())
                .unwrap_or_default(),
            None => self.modules.join("."),
        }
    }

    /// Records where the module `path` is, and whether what declares it
    /// opens it too (`[<AutoOpen>]`).
    fn record_module(&mut self, path: String, auto_open: bool, span: (usize, usize)) {
        let mut attributes = vec![cgg_core::FSHARP_MODULE_ATTR.to_string()];
        if auto_open {
            attributes.push(cgg_core::FSHARP_AUTO_OPEN_ATTR.to_string());
        }
        self.facts
            .attributed_containers
            .push(cgg_core::AttributedContainer {
                start_byte: span.0 as u32,
                end_byte: span.1 as u32,
                attributes,
                owner: path,
            });
    }
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }
    fn qn(&self, simple: &str) -> String {
        if self.scope.is_empty() {
            simple.into()
        } else {
            format!("{}.{simple}", self.scope.join("."))
        }
    }
    /// Records `module L = A.B` as a `module-abbrev` import; false for
    /// any other module definition.
    fn record_module_abbrev(&mut self, node: Node) -> bool {
        let mut c = node.walk();
        let blocks: Vec<Node> = node.children_by_field_name("block", &mut c).collect();
        let [block] = blocks.as_slice() else {
            return false;
        };
        // `A.B.C` reads as `A.B` dot `C`.
        if !matches!(
            block.kind(),
            "long_identifier_or_op" | "long_identifier" | "dot_expression"
        ) {
            return false;
        }
        let Some(id) = self.child_kind(node, "identifier") else {
            return false;
        };
        let (alias, path) = (
            self.text(id).trim().to_string(),
            self.text(*block).trim().to_string(),
        );
        let module_path = path
            .split('.')
            .all(|s| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_'));
        if alias.is_empty() || !module_path {
            return false;
        }
        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: "module-abbrev".into(),
            path,
            alias,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
        });
        true
    }

    fn child_kind<'n>(&self, node: Node<'n>, kind: &str) -> Option<Node<'n>> {
        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                if c.node().kind() == kind {
                    return Some(c.node());
                }
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
        None
    }

    fn walk(&mut self, node: Node) {
        if self.reference_sites {
            self.capture_value_positions(node);
        }
        // The grammar may hold in a type what follows it, after a syntax it
        // misreads. A declaration opening its line no deeper than the type
        // does is outside it.
        if let Some(&indent) = self.type_indents.last()
            && matches!(
                node.kind(),
                "function_or_value_defn"
                    | "member_defn"
                    | "module_defn"
                    | "import_decl"
                    | "type_definition"
            )
            && node.start_position().column <= indent
        {
            let scope = std::mem::take(&mut self.scope);
            let bases = std::mem::take(&mut self.bases);
            let indents = std::mem::take(&mut self.type_indents);
            self.walk(node);
            (self.scope, self.bases, self.type_indents) = (scope, bases, indents);
            return;
        }
        match node.kind() {
            // Every kind of type holds members; `type T with …` extends the
            // type it names (`System.String`: `String`).
            "anon_type_defn"
            | "record_type_defn"
            | "union_type_defn"
            | "enum_type_defn"
            | "interface_type_defn"
            | "type_extension"
            | "type_abbrev_defn"
            | "exception_definition" => {
                let name = self
                    .child_kind(node, "type_name")
                    .and_then(|n| n.child_by_field_name("type_name"))
                    .or_else(|| node.child_by_field_name("exception_name"))
                    .map(|n| self.text(n))
                    .map(|t| t.rsplit('.').next().unwrap_or(t).trim().to_string())
                    .unwrap_or_default();
                if !name.is_empty() {
                    let mut attributes =
                        super::attrs::collect_with_preceding(node, self.source);
                    if node.kind() != "type_extension" {
                        self.types.push(name.clone());
                    } else if !self.types.contains(&name) {
                        attributes.push(cgg_core::FSHARP_EXTENSION_ATTR.to_string());
                    }
                    if !attributes.is_empty() {
                        self.facts.attributed_containers.push(
                            cgg_core::AttributedContainer {
                                start_byte: node.start_byte() as u32,
                                end_byte: node.end_byte() as u32,
                                attributes,
                                owner: name.clone(),
                            },
                        );
                    }
                    let inherits = self.child_kind(node, "class_inherits_decl");
                    let bases = self.declared_bases(node, inherits);
                    self.scope.push(name);
                    self.type_indents.push(line_indent(self.source, node));
                    self.bases.push(bases);
                    self.record_primary_constructor(node, inherits);
                    self.walk_children(node);
                    self.bases.pop();
                    self.scope.pop();
                    self.type_indents.pop();
                } else {
                    self.walk_children(node);
                }
                return;
            }
            "function_or_value_defn" => {
                self.record_let(node);
                self.walk_children(node);
                return;
            }
            "member_defn" => {
                self.record_member(node);
                self.walk_children(node);
                return;
            }
            // `module L = A.B`, a module abbreviation (the grammar reads it
            // as a `module_defn` whose block is one long identifier, or as
            // a `module_abbrev`): `L.f` is `A.B.f`.
            "module_defn" | "module_abbrev" if self.record_module_abbrev(node) => {
                return;
            }
            // `namespace A.B` / `module A.B.Mod` (the file's) and a nested
            // `module Inner =`: the path a module-qualified call names.
            "namespace" | "named_module" | "module_defn" => {
                let name = if node.kind() == "module_defn" {
                    self.child_kind(node, "identifier")
                } else {
                    node.child_by_field_name("name")
                }
                .map(|n| self.text(n).trim().to_string())
                .filter(|n| !n.is_empty() && n != "global");
                let auto_open = super::attrs::collect(node, self.source)
                    .iter()
                    .any(|a| is_auto_open(a));
                match name {
                    Some(n) => {
                        if self.layout.is_none()
                            && (auto_open || node.kind() == "module_defn")
                        {
                            let mut path = self.modules.join(".");
                            if !path.is_empty() {
                                path.push('.');
                            }
                            path.push_str(&n);
                            let span = (node.start_byte(), node.end_byte());
                            self.record_module(path, auto_open, span);
                        }
                        if node.kind() != "module_defn"
                            && !self.facts.packages.contains(&n)
                        {
                            self.facts.packages.push(n.clone());
                        }
                        self.modules.push(n);
                        self.walk_children(node);
                        self.modules.pop();
                    }
                    None => self.walk_children(node),
                }
                return;
            }
            // Read off the text with the modules.
            "import_decl" if self.layout.is_some() => return,
            "import_decl" => {
                if let Some(li) = self.child_kind(node, "long_identifier") {
                    let path = self.text(li).to_string();
                    if !path.is_empty() {
                        let scope = fsharp_open_scope(node);
                        self.facts.imports.push(ImportRecord {
                            scope,
                            kind: "open".into(),
                            path,
                            alias: String::new(),
                            site_line: (node.start_position().row as u32) + 1,
                            site_byte: node.start_byte() as u32,
                        });
                    }
                }
                return;
            }
            "application_expression" => {
                self.record_call(node);
                self.walk_children(node);
                return;
            }
            "infix_expression" => self.record_piped_call(node),
            _ => {}
        }
        self.walk_children(node);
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

    fn record_let(&mut self, node: Node) {
        // Every function binding is a callable: `let f x = …`, the
        // `let f (x: T) : R = …` form the grammar reads as a value
        // pattern, and each binding of `let rec f … and g …`.
        for (i, b) in crate::locals::fsharp_let_bindings(node, self.source)
            .into_iter()
            .enumerate()
        {
            let Some(ident) = b.name else {
                self.record_function_alias(&b);
                continue;
            };
            let name = self.text(ident).to_string();
            if name.is_empty() {
                continue;
            }
            // The first binding starts at the `let` (and its attributes);
            // a later one at its `and`.
            let text = self.source.get(b.start..b.end).unwrap_or_default();
            let qn = self.module_qn(&name, b.start);
            self.facts.definitions.push(DefRecord {
                simple_name: name,
                qualified_name: qn,
                variant: if self.scope.is_empty() {
                    DefVariant::FreeFunction
                } else {
                    DefVariant::InherentMethod
                },
                start_line: (b.start_row as u32) + 1,
                end_line: (b.end_row as u32) + 1,
                start_byte: b.start as u32,
                end_byte: b.end as u32,
                signature_hint: super::extract_signature(
                    std::str::from_utf8(text).unwrap_or(""),
                ),
                visibility: String::new(),
                // F# attributes are `[<FunctionName("X")>]`, which the
                // shared collector reads like any other. Recorded from
                // 0.6.8; before that F# could not match an attribute rule
                // at all, so Azure Functions — a first-party .NET runtime —
                // had nothing to key on.
                attributes: if i == 0 {
                    super::attrs::collect_with_preceding(node, self.source)
                } else {
                    Vec::new()
                },
                base_types: self.bases.last().cloned().unwrap_or_default(),
                ..Default::default()
            });
        }
    }

    /// `let f = M.f` at module level: a bare `f` there is `M.f`. Recorded
    /// as an abbreviation of the path, like a module's.
    fn record_function_alias(&mut self, b: &crate::locals::FsharpLet) {
        let Some(path) = crate::locals::fsharp_alias_target(b, self.source) else {
            return;
        };
        if !self.scope.is_empty() || !path.starts_with(|c: char| c.is_uppercase()) {
            return;
        }
        let alias = path.rsplit('.').next().unwrap_or_default().to_string();
        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: "module-abbrev".into(),
            path: path.to_string(),
            alias,
            site_line: (b.start_row as u32) + 1,
            site_byte: b.start as u32,
        });
    }

    fn record_member(&mut self, node: Node) {
        // `new(…) = Box(…)`: an additional constructor, named after its
        // type as the primary one is.
        if self.child_kind(node, "additional_constr_defn").is_some() {
            if let Some(ty) = self.scope.last().cloned() {
                self.push_constructor(
                    &ty,
                    node,
                    node.end_byte(),
                    node.end_position().row,
                );
            }
            return;
        }
        if let Some(sig) = self.child_kind(node, "member_signature") {
            self.record_abstract_slot(node, sig);
            return;
        }
        let Some(method) = self.child_kind(node, "method_or_prop_defn") else {
            return;
        };
        let Some(prop) = self.child_kind(method, "property_or_ident") else {
            return;
        };
        // property_or_ident contains identifier(s); we want the last one (after `this.`)
        let mut last_ident: Option<Node> = None;
        let mut c = prop.walk();
        if c.goto_first_child() {
            loop {
                if c.node().kind() == "identifier" {
                    last_ident = Some(c.node());
                }
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
        let Some(name_node) = last_ident else { return };
        let name = self.text(name_node).to_string();
        if name.is_empty() {
            return;
        }
        let qn = self.qn(&name);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: name,
            qualified_name: qn,
            variant: DefVariant::InherentMethod,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            // F# attributes are `[<FunctionName("X")>]`, which the
            // shared collector reads like any other. Recorded from
            // 0.6.8; before that F# could not match an attribute rule
            // at all, so Azure Functions — a first-party .NET runtime —
            // had nothing to key on.
            attributes: super::attrs::collect_with_preceding(node, self.source),
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    /// `abstract M : int -> int` of an interface or class: a declaration
    /// calls through the type reach, as another language's bodiless method
    /// is. A property slot (`abstract Name : string`) is not called.
    fn record_abstract_slot(&mut self, node: Node, sig: Node) {
        let Some(name) = self.child_kind(sig, "identifier") else {
            return;
        };
        let method = self
            .child_kind(sig, "curried_spec")
            .is_some_and(|s| self.child_kind(s, "->").is_some());
        if self.signature_file
            || !method
            || self.scope.is_empty()
            || self.child_kind(node, "abstract").is_none()
        {
            return;
        }
        let name = self.text(name).to_string();
        let mut attributes = super::attrs::collect_with_preceding(node, self.source);
        attributes.push(super::attrs::ABSTRACT_MARKER.to_string());
        self.facts.definitions.push(DefRecord {
            qualified_name: self.qn(&name),
            simple_name: name,
            variant: DefVariant::InherentMethod,
            start_line: (node.start_position().row as u32) + 1,
            end_line: (node.end_position().row as u32) + 1,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes,
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    /// The type `inherit` names (`simple_type`, or a `generic_type` for
    /// `inherit Hub<IClient>()`) or `None`.
    fn inherited_type<'t>(&self, inherits: Node<'t>) -> Option<Node<'t>> {
        let mut c = inherits.walk();
        inherits
            .named_children(&mut c)
            .find(|n| matches!(n.kind(), "simple_type" | "generic_type"))
    }

    /// A type definition's declared bases, as written: the `inherit`ed
    /// class, then each `interface I with` it implements, in order. An
    /// interface implementation is the only way an F# type implements an
    /// interface, so a .NET rule keyed on one (Quartz `IJob`, Orleans
    /// grain interfaces, `IHandleMessages<T>`) sees it only through here.
    /// Interfaces of an object expression (`{ new I with … }`) belong to
    /// that expression, not to the enclosing type, and are not read.
    fn declared_bases(&self, node: Node, inherits: Option<Node>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if let Some(t) = inherits.and_then(|i| self.inherited_type(i)) {
            out.push(self.text(t).trim().to_string());
        }
        let mut c = node.walk();
        for elems in node.named_children(&mut c) {
            if elems.kind() != "type_extension_elements" {
                continue;
            }
            let mut c2 = elems.walk();
            for imp in elems.named_children(&mut c2) {
                if imp.kind() != "interface_implementation" {
                    continue;
                }
                let mut c3 = imp.walk();
                if let Some(t) = imp
                    .named_children(&mut c3)
                    .find(|n| matches!(n.kind(), "simple_type" | "generic_type"))
                {
                    out.push(self.text(t).trim().to_string());
                }
            }
        }
        out.retain(|t| !t.is_empty());
        out
    }

    /// `type Box(x: int) = inherit Base(x) …`: the primary constructor,
    /// named after the type and spanning its header — the parameters and
    /// the `inherit` clause, whose `Base(x)` is the `super` call it makes
    /// — but not the members, which are callables of their own. A type
    /// with no parameter list (a record, a union, a module-like type) has
    /// none.
    fn record_primary_constructor(&mut self, node: Node, inherits: Option<Node>) {
        let Some(args) = self.child_kind(node, "primary_constr_args") else {
            return;
        };
        let Some(ty) = self.scope.last().cloned() else {
            return;
        };
        let last = inherits.unwrap_or(args);
        self.push_constructor(&ty, node, last.end_byte(), last.end_position().row);
        let Some(inherits) = inherits else { return };
        let Some(base) = self.inherited_type(inherits) else {
            return;
        };
        // `inherit Base` with no argument list calls no constructor here.
        if base.next_named_sibling().is_none() {
            return;
        }
        let name = crate::receiver::type_simple_name(self.text(base))
            .trim()
            .to_string();
        if name.is_empty() {
            return;
        }
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: "super".to_string(),
            site_line: (base.start_position().row as u32) + 1,
            site_byte: base.start_byte() as u32,
            not_def: Some(node.start_byte() as u32),
            ..Default::default()
        });
    }

    /// A constructor of type `ty` spanning `node`'s start to `end`.
    fn push_constructor(&mut self, ty: &str, node: Node, end: usize, end_row: usize) {
        let text =
            std::str::from_utf8(&self.source[node.start_byte()..end]).unwrap_or("");
        self.facts.definitions.push(DefRecord {
            simple_name: ty.to_string(),
            qualified_name: self.qn(ty),
            variant: DefVariant::Constructor,
            start_line: (node.start_position().row as u32) + 1,
            end_line: (end_row as u32) + 1,
            start_byte: node.start_byte() as u32,
            end_byte: end as u32,
            signature_hint: super::extract_signature(text),
            visibility: String::new(),
            // Attributes above a type are the type's
            // (`FileFacts::attributed_containers`).
            attributes: if node.kind() == "member_defn" {
                super::attrs::collect_with_preceding(node, self.source)
            } else {
                // `type T [<Inject>] (x: int)`.
                self.child_kind(node, "primary_constr_args")
                    .map(|a| super::attrs::collect(a, self.source))
                    .unwrap_or_default()
            },
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    /// `x |> f`, `(x, y) ||> M.f`, `f <| x`: a call of the function the
    /// operator applies, when it is a name. One with arguments of its own
    /// (`x |> f a`) is an application, which [`Self::record_call`] reads.
    fn record_piped_call(&mut self, node: Node) {
        let Some(mut callee) = piped_callee(node, self.source) else {
            return;
        };
        if callee.kind() == "typed_expression"
            && let Some(applied) = callee.named_child(0)
        {
            callee = applied;
        }
        if !matches!(
            callee.kind(),
            "long_identifier_or_op" | "long_identifier" | "identifier"
        ) {
            return;
        }
        let path = match callee.kind() {
            "long_identifier_or_op" => callee.named_child(0).unwrap_or(callee),
            _ => callee,
        };
        let mut idents: Vec<String> = Vec::new();
        if path.kind() == "identifier" {
            idents.push(self.text(path).to_string());
        } else {
            let mut c = path.walk();
            idents.extend(
                path.named_children(&mut c)
                    .filter(|k| k.kind() == "identifier")
                    .map(|k| self.text(k).to_string()),
            );
        }
        let Some(name) = idents.pop().filter(|n| !n.is_empty()) else {
            return;
        };
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: idents.join("."),
            site_line: (callee.start_position().row as u32) + 1,
            site_byte: callee.start_byte() as u32,
            ..Default::default()
        });
    }

    fn record_call(&mut self, node: Node) {
        // application_expression: first child is the callee. May be nested
        // application_expression (curried application) — descend leftward,
        // from the outermost one only: `f a b` is one call.
        if node.parent().is_some_and(|p| {
            p.kind() == "application_expression" && p.child(0) == Some(node)
        }) {
            return;
        }
        let mut cur = node;
        // Where the site is: the application, or the callee itself when
        // the grammar folded it into an operator expression.
        let mut site = node;
        loop {
            if let Some(mut first) = cur.child(0) {
                if first.kind() == "application_expression" {
                    cur = first;
                    continue;
                }
                // `xs |> f a`, `x + f y`: application binds tighter than
                // any operator, but the grammar reads `(xs |> f) a`. The
                // callee is the operator's right operand.
                if first.kind() == "infix_expression" {
                    // Unless what it is "applied" to is a block the
                    // grammar lost track of (`while a < b.Length do …`).
                    if applies_to_block(cur) {
                        break;
                    }
                    match last_named(first) {
                        // An application of its own: the walk records it.
                        Some(r) if r.kind() == "application_expression" => break,
                        Some(r) => {
                            first = r;
                            site = r;
                        }
                        None => break,
                    }
                }
                // `f<int> x`: a type application (`typed_expression`)
                // calls what it applies type arguments to.
                if first.kind() == "typed_expression"
                    && let Some(applied) = first.named_child(0)
                {
                    first = applied;
                }
                let inner = if first.kind() == "long_identifier_or_op" {
                    first.child(0).unwrap_or(first)
                } else {
                    first
                };
                match inner.kind() {
                    // `A.B.f x` the grammar splits as `A.B` dot `f` (inside an
                    // operator expression, WS34): the same dotted call.
                    "dot_expression" => {
                        let (Some(base), Some(field)) = (
                            inner.child_by_field_name("base"),
                            inner.child_by_field_name("field"),
                        ) else {
                            break;
                        };
                        // `N.S` dot `Mod.h`: the whole path is `N.S.Mod.h`.
                        let full: String =
                            format!("{}.{}", self.text(base), self.text(field))
                                .split_whitespace()
                                .collect();
                        let path_like = full.split('.').all(|seg| {
                            !seg.is_empty()
                                && seg.chars().all(|c| c.is_alphanumeric() || c == '_')
                        });
                        let (recv, name) = full
                            .rsplit_once('.')
                            .map(|(a, b)| (a.to_string(), b.to_string()))
                            .unwrap_or_default();
                        if path_like && !recv.is_empty() && !name.is_empty() {
                            self.facts.references.push(RefRecord {
                                name,
                                receiver_hint: recv,
                                site_line: (site.start_position().row as u32) + 1,
                                site_byte: site.start_byte() as u32,
                                arity: None,
                                ..Default::default()
                            });
                        }
                    }
                    "long_identifier" => {
                        // Dotted: take last identifier as name, prefix as receiver.
                        let mut idents: Vec<String> = Vec::new();
                        let mut c = inner.walk();
                        if c.goto_first_child() {
                            loop {
                                if c.node().kind() == "identifier" {
                                    idents.push(self.text(c.node()).to_string());
                                }
                                if !c.goto_next_sibling() {
                                    break;
                                }
                            }
                        }
                        if let Some(name) = idents.pop() {
                            let receiver = idents.join(".");
                            self.facts.references.push(RefRecord {
                                name,
                                receiver_hint: receiver,
                                site_line: (site.start_position().row as u32) + 1,
                                site_byte: site.start_byte() as u32,
                                ..Default::default()
                            });
                        }
                    }
                    "identifier" => {
                        let name = self.text(inner).to_string();
                        // `new() = Box(1)` delegates to another constructor
                        // of `Box`, never to itself.
                        let not_def = (self.scope.last() == Some(&name))
                            .then(|| {
                                std::iter::successors(node.parent(), |n| n.parent())
                                    .find(|n| n.kind() == "additional_constr_defn")
                                    .and_then(|a| a.parent())
                                    .map(|m| m.start_byte() as u32)
                            })
                            .flatten();
                        self.facts.references.push(RefRecord {
                            name,
                            receiver_hint: String::new(),
                            site_line: (site.start_position().row as u32) + 1,
                            site_byte: site.start_byte() as u32,
                            not_def,
                            ..Default::default()
                        });
                    }
                    _ => {}
                }
            }
            break;
        }
    }
}

impl FsharpWalker<'_> {
    /// Functions used as values, when the run records reference sites: an
    /// application's arguments (`List.map f xs`), an operator's operands
    /// (`xs |> f`, `f >> g`), a record or object-expression field value,
    /// list, array and tuple elements, and the value a `let` or member
    /// returns (`let handler = f`). Recorded the way the call would be —
    /// `f` bare, `M.f` through a module or type — marked `value_ref`.
    /// A capitalized bare name is a union case or type, and a member read
    /// through a variable (`x.Length`) a property read, so neither is
    /// recorded. Names a parameter or local binds are dropped through the
    /// F# locals (`value_refs::prune`).
    fn capture_value_positions(&mut self, node: Node) {
        let mut values: Vec<Node> = Vec::new();
        match node.kind() {
            "application_expression" => {
                let mut c = node.walk();
                values.extend(node.named_children(&mut c).skip(1));
            }
            "infix_expression" => {
                // Only an operator that takes a function: arithmetic and
                // comparison operands are data, but `Foo(key = v)` passes
                // `v` as a named argument.
                let op = node
                    .named_children(&mut node.walk())
                    .find(|k| k.kind() == "infix_op")
                    .map_or("", |op| self.text(op));
                if op == "=" && named_argument(node) {
                    values.extend(last_named(node));
                }
                if !FUNCTION_OPERATORS.contains(&op) {
                    for v in values {
                        self.value_ref_in(v, 0);
                    }
                    return;
                }
                let mut c = node.walk();
                let mut operands: Vec<Node> = node
                    .named_children(&mut c)
                    .filter(|k| k.kind() != "infix_op")
                    .collect();
                // `(xs |> f) a` as the grammar reads `xs |> f a`: the right
                // operand is the callee (`record_call`).
                let callee = node.parent().is_some_and(|p| {
                    p.kind() == "application_expression"
                        && p.child(0).is_some_and(|f| f.id() == node.id())
                        && !applies_to_block(p)
                });
                if callee {
                    operands.pop();
                }
                // The function a pipe applies is called, not passed.
                if let Some(called) = piped_callee(node, self.source) {
                    operands.retain(|o| o.id() != called.id());
                }
                values.extend(operands);
            }
            // `{ F = f }`, `x.OnClick <- f`.
            "field_initializer" | "mutate_expression" => {
                values.extend(node.child_by_field_name("value"))
            }
            "list_expression" | "array_expression" | "tuple_expression" => {
                let mut c = node.walk();
                values.extend(node.named_children(&mut c));
            }
            "function_or_value_defn" => {
                let mut c = node.walk();
                values.extend(node.children_by_field_name("body", &mut c));
            }
            "method_or_prop_defn" => {
                // The body: the last child, unless that is the name or the
                // parameters.
                let mut c = node.walk();
                let mut last = None;
                if c.goto_first_child() {
                    loop {
                        if c.node().is_named() {
                            last = Some((c.node(), c.field_name().is_some()));
                        }
                        if !c.goto_next_sibling() {
                            break;
                        }
                    }
                }
                values.extend(last.filter(|(_, field)| !field).map(|(n, _)| n));
            }
            _ => return,
        }
        for v in values {
            self.value_ref_in(v, 0);
        }
    }

    fn value_ref_in(&mut self, v: Node, depth: u8) {
        if depth > 4 {
            return;
        }
        match v.kind() {
            "long_identifier_or_op" => {
                if let Some(inner) = v.named_child(0) {
                    self.value_ref_in(inner, depth + 1);
                }
                return;
            }
            "paren_expression" => {
                if let Some(inner) = last_named(v) {
                    self.value_ref_in(inner, depth + 1);
                }
                return;
            }
            "identifier" | "long_identifier" => {}
            _ => return,
        }
        let mut idents: Vec<Node> = Vec::new();
        if v.kind() == "identifier" {
            idents.push(v);
        } else {
            let mut c = v.walk();
            idents.extend(
                v.named_children(&mut c)
                    .filter(|k| k.kind() == "identifier"),
            );
        }
        let Some(name_node) = idents.pop() else {
            return;
        };
        let name = self.text(name_node).to_string();
        let lower = |t: &str| t.starts_with(|c: char| c.is_lowercase() || c == '_');
        let receiver: Vec<&str> = idents.iter().map(|i| self.text(*i)).collect();
        match receiver.first() {
            None if !lower(&name) => return,
            Some(head) if lower(head) => return,
            _ => {}
        }
        if name.is_empty() || name == "_" {
            return;
        }
        let receiver_hint = receiver.join(".");
        self.facts.references.push(RefRecord {
            name,
            receiver_hint,
            site_line: (name_node.start_position().row as u32) + 1,
            site_byte: name_node.start_byte() as u32,
            value_ref: true,
            ..Default::default()
        });
    }
}

/// The operators whose operands are functions: pipelines, composition
/// and the common monadic and applicative combinators.
const FUNCTION_OPERATORS: &[&str] = &[
    "|>", "||>", "|||>", "<|", "<||", "<|||", ">>", "<<", ">>=", "=<<", ">=>", "<=<",
    "<!>", "<*>", "<&>", "<^>",
];

/// Whether an `a = b` is an argument of its own in `f(a = b, …)`. In
/// `f(a = g x)`, which the grammar reads as `(a = g) x`, `g` is called.
fn named_argument(infix: Node) -> bool {
    let (mut inner, mut at) = (infix, infix.parent());
    while let Some(around) =
        at.filter(|n| matches!(n.kind(), "tuple_expression" | "paren_expression"))
    {
        (inner, at) = (around, around.parent());
    }
    // `F<int>(…)` has its parentheses, or a lone argument, in the call itself.
    at.is_some_and(|n| {
        n.kind() == "application_expression"
            && n.child(0).is_some_and(|head| head.id() != inner.id())
    })
}

/// The operand a pipe operator applies: the right one of `x |> f`, the
/// left one of `f <| x`. `None` for another operator, and where the
/// grammar folded the operand's own arguments around the operator
/// (`(xs |> f) a` for `xs |> f a`).
fn piped_callee<'n>(infix: Node<'n>, source: &[u8]) -> Option<Node<'n>> {
    let op = infix
        .named_children(&mut infix.walk())
        .find(|k| k.kind() == "infix_op")?;
    let forward = match op.utf8_text(source).ok()? {
        "|>" | "||>" | "|||>" => true,
        "<|" | "<||" | "<|||" => false,
        _ => return None,
    };
    if !forward {
        return infix.named_child(0).filter(|n| n.id() != op.id());
    }
    let folded = infix.parent().is_some_and(|p| {
        p.kind() == "application_expression"
            && p.child(0).is_some_and(|f| f.id() == infix.id())
            && !applies_to_block(p)
    });
    if folded {
        return None;
    }
    last_named(infix).filter(|n| n.id() != op.id())
}

/// Whether an application's first argument is a block (`do …`, `if …`,
/// a `let … in …`): the grammar folding a statement into an application
/// (`while i < s.Length do …`), not a call.
fn applies_to_block(app: Node) -> bool {
    app.child(1).is_some_and(|a| {
        matches!(
            a.kind(),
            "do_expression"
                | "if_expression"
                | "match_expression"
                | "while_expression"
                | "for_expression"
                | "try_expression"
                | "declaration_expression"
                | "sequential_expression"
        )
    })
}

/// The indentation of the line `n` starts on.
fn line_indent(source: &[u8], n: Node) -> usize {
    let start = n.start_byte() - n.start_position().column;
    source[start..]
        .iter()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count()
}

/// The last named child of `n`.
fn last_named(n: Node) -> Option<Node> {
    n.named_child(n.named_child_count().checked_sub(1)? as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_fsharp::LANGUAGE_FSHARP.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        FsharpPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/x.fs"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn let_binding_with_args() {
        let src = "module M\nlet greet name = printfn \"Hi\"\nlet add a b = a + b\n";
        let f = extract(src);
        let names: Vec<_> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert!(names.contains(&"greet"), "got: {names:?}");
        assert!(names.contains(&"add"), "got: {names:?}");
    }

    #[test]
    fn type_members() {
        let src = "type Service(name: string) =\n    member this.Run() = printfn \"x\"\n    member this.Stop() = ()\n";
        let f = extract(src);
        let qns: Vec<_> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(qns.iter().any(|q| q.ends_with("Run")), "got: {qns:?}");
        assert!(qns.iter().any(|q| q.ends_with("Stop")), "got: {qns:?}");
    }

    #[test]
    fn open_is_import() {
        let src = "open System\nopen System.IO\n";
        let f = extract(src);
        assert!(f.imports.iter().any(|i| i.path == "System"));
        assert!(f.imports.iter().any(|i| i.path == "System.IO"));
    }

    #[test]
    fn application_captured() {
        let src = "let go () = greet \"x\"\nlet h () = s.Run()\n";
        let f = extract(src);
        assert!(
            f.references.iter().any(|r| r.name == "greet"),
            "refs: {:?}",
            f.references
        );
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "Run" && r.receiver_hint == "s"),
            "refs: {:?}",
            f.references
        );
    }

    /// C1: `f<int> 1` / `M.f<int> 1` are calls of `f`, never dropped.
    #[test]
    fn type_application_calls_are_recorded() {
        let f = extract(
            "module M\nlet g () =\n    f<int> 1\n    N.h<string> \"a\"\n    f 2\n",
        );
        let calls: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert_eq!(
            calls.iter().filter(|c| **c == ("f", "")).count(),
            2,
            "{calls:?}"
        );
        assert!(calls.contains(&("h", "N")), "{calls:?}");
    }

    /// `inherit Base<T>()` and `interface I with` are bases of every member
    /// of the type, as a `simple_type` inherit always was; an object
    /// expression's interface is not the enclosing type's.
    #[test]
    fn generic_inherits_and_interface_implementations_are_bases() {
        let f = extract(
            "module M\ntype B() =\n    inherit Hub<IClient>()\n    member x.Y = 1\n\
             type D() =\n    inherit Base()\n    interface IJob with\n        member this.Execute(c) = 1\n\
             \x20   interface IHandleMessages<Foo> with\n        member this.Handle(m) = 2\n\
             type E() =\n    member x.Mk() = { new IDisposable with member _.Dispose() = () }\n",
        );
        let bases = |qn: &str| {
            f.definitions
                .iter()
                .find(|d| d.qualified_name == qn)
                .unwrap_or_else(|| panic!("{qn}: {:?}", f.definitions))
                .base_types
                .clone()
        };
        assert_eq!(bases("B.Y"), vec!["Hub<IClient>"]);
        assert_eq!(bases("B.B"), vec!["Hub<IClient>"]);
        assert_eq!(
            bases("D.Execute"),
            vec!["Base", "IJob", "IHandleMessages<Foo>"]
        );
        assert_eq!(
            bases("D.Handle"),
            vec!["Base", "IJob", "IHandleMessages<Foo>"]
        );
        assert!(bases("E.Mk").is_empty());
        // The generic base's constructor is called like a plain one.
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "Hub" && r.receiver_hint == "super"),
            "{:?}",
            f.references
        );
    }

    // WS22 (WS21 carry-over): the primary and additional constructors are
    // callables named after their type; `inherit Base(x)` calls the base's.
    #[test]
    fn constructors_are_recorded() {
        let f = extract(
            "module M\ntype B(n: int) =\n  member this.N = n\ntype C(x: int) =\n  inherit B(x)\n  new() = C(1)\n  member this.X = x\ntype R = { A: int }\n",
        );
        let ctors: Vec<(&str, u32)> = f
            .definitions
            .iter()
            .filter(|d| d.variant == DefVariant::Constructor)
            .map(|d| (d.qualified_name.as_str(), d.start_line))
            .collect();
        assert_eq!(ctors, vec![("B.B", 2), ("C.C", 4), ("C.C", 6)]);
        let x = f
            .definitions
            .iter()
            .find(|d| d.qualified_name == "C.X")
            .unwrap();
        assert_eq!(x.base_types, vec!["B"]);
        let refs: Vec<(&str, &str, bool)> = f
            .references
            .iter()
            .map(|r| {
                (
                    r.name.as_str(),
                    r.receiver_hint.as_str(),
                    r.not_def.is_some(),
                )
            })
            .collect();
        assert!(refs.contains(&("B", "super", true)), "{refs:?}");
        assert!(refs.contains(&("C", "", true)), "{refs:?}");
        // Near miss: a record type has no constructor node.
        assert!(!f.definitions.iter().any(|d| d.qualified_name == "R.R"));
    }

    #[test]
    fn every_function_binding_is_a_callable() {
        let f = extract(
            "module M\nlet rec ra x = rb x\nand rb (y: int) : int = ra y\nand [<A>] rc z = z\nlet getCol (s: int) : int = s\nlet private pf (x: int) : int = x\nlet value = 1\nlet lam = fun x -> x\nlet Wrap w = w\nlet (a, b) = (1, 2)\n",
        );
        let defs: Vec<(&str, u32, u32)> = f
            .definitions
            .iter()
            .map(|d| (d.simple_name.as_str(), d.start_line, d.end_line))
            .collect();
        for (name, line) in [
            ("ra", 2),
            ("rb", 3),
            ("rc", 4),
            ("getCol", 5),
            ("pf", 6),
            ("lam", 8),
        ] {
            assert!(
                defs.iter()
                    .any(|(n, s, e)| *n == name && *s == line && *e == line),
                "{name} at {line}: {defs:?}"
            );
        }
        // Near misses: values and a destructuring stay values.
        for name in ["value", "a", "b"] {
            assert!(!defs.iter().any(|(n, ..)| *n == name), "{name}: {defs:?}");
        }
        // Each `and` binding spans only itself.
        let rb = f
            .definitions
            .iter()
            .find(|d| d.simple_name == "rb")
            .unwrap();
        let ra = f
            .definitions
            .iter()
            .find(|d| d.simple_name == "ra")
            .unwrap();
        assert!(ra.end_byte <= rb.start_byte, "{ra:?} {rb:?}");
    }

    fn extract_with_refs(src: &str, refs: bool) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_fsharp::LANGUAGE_FSHARP.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        FsharpPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(refs),
            FileId::new(0),
            &PathBuf::from("/tmp/x.fs"),
            &tree,
            src.as_bytes(),
        )
    }

    /// WS26b: a function used as a value is a reference site only when the
    /// run asks for them; an application's head and what
    /// `|>` pipes into are calls, never values.
    #[test]
    fn function_values_are_reference_sites() {
        let src = "module V\nlet h = List.map g1 [1]\nlet k = [1] |> List.map g2 |> M.g3\nlet c = g4 >> g5\nlet r = { Handler = g6; Other = M.G7 }\nlet l = [ g8; None ]\nlet a = [| g9 |]\nlet v = g10\nlet run () = head 1 + s.Length\n";
        let f = extract_with_refs(src, true);
        let got: Vec<(String, String)> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.receiver_hint.clone(), r.name.clone()))
            .collect();
        for (recv, name) in [
            ("", "g1"),
            ("", "g2"),
            ("", "g4"),
            ("", "g5"),
            ("", "g6"),
            ("M", "G7"),
            ("", "g8"),
            ("", "g9"),
            ("", "g10"),
        ] {
            assert!(
                got.contains(&(recv.to_string(), name.to_string())),
                "missing {recv}.{name} in {got:?}"
            );
        }
        let names: Vec<&str> = got.iter().map(|(_, n)| n.as_str()).collect();
        for n in ["head", "map", "None", "Length", "run", "g3"] {
            assert!(!names.contains(&n), "{n} recorded: {got:?}");
        }
        assert!(
            !extract_with_refs(src, false)
                .references
                .iter()
                .any(|r| r.value_ref)
        );
    }

    /// WS26b: the grammar reads `xs |> f a` as `(xs |> f) a` and
    /// `x + g y` as `(x + g) y`; the callee is the operator's right operand.
    #[test]
    fn a_call_folded_into_an_operator_is_recorded() {
        let f = extract("let run xs =\n    xs |> step 1 |> ignore\n    1 + other 2\n");
        let calls: Vec<&str> = f
            .references
            .iter()
            .filter(|r| !r.value_ref)
            .map(|r| r.name.as_str())
            .collect();
        assert!(calls.contains(&"step"), "{calls:?}");
        assert!(calls.contains(&"other"), "{calls:?}");
        // Near miss: the left operand is not the callee.
        assert!(!calls.contains(&"xs"), "{calls:?}");
    }

    /// WS26b near misses: a comparison (`=`), a function called in a named
    /// argument and an arithmetic operand are data, and a `while … do` block the grammar
    /// folds into an application is no call.
    #[test]
    fn data_operands_and_folded_blocks_are_not_functions() {
        let f = extract_with_refs(
            "let f () =\n    let n = a + sizeFn\n    while i < target.Length do\n        i <- i + 1\n",
            true,
        );
        let names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        for n in ["sizeFn", "Length"] {
            assert!(!names.contains(&n), "{n}: {names:?}");
        }
        // A named argument passes its value as a positional one does.
        let f = extract_with_refs(
            "let f () =\n    Foo(key = keyFn, k2 = called 1, k3 = B.also 2)\n    Foo<int>(key = keyFn2)\n    if a = cmpFn then 1 else 0\n",
            true,
        );
        let values: Vec<&str> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| r.name.as_str())
            .collect();
        assert_eq!(values, ["keyFn", "keyFn2"]);
    }

    #[test]
    fn an_open_in_a_nested_module_is_that_modules() {
        let src = "module Main\nmodule Inner1 =\n    open M\n    let a () = f ()\n\
                   module Inner2 =\n    open N\n    let b () = f ()\nopen O\nlet c () = f ()\n";
        let f = extract(src);
        let opens: Vec<(&str, Option<(u32, u32)>)> = f
            .imports
            .iter()
            .filter(|i| i.kind == "open")
            .map(|i| (i.path.as_str(), i.scope))
            .collect();
        let m = src.find("open M").unwrap() as u32;
        let n = src.find("open N").unwrap() as u32;
        let inner2 = src.find("module Inner2").unwrap() as u32;
        assert_eq!(opens[0].0, "M");
        assert_eq!(opens[0].1.map(|s| s.0), Some(m));
        assert!(opens[0].1.unwrap().1 <= inner2, "{opens:?}");
        assert_eq!(opens[1].1.map(|s| s.0), Some(n));
        assert_eq!(opens[2], ("O", None));
    }

    #[test]
    fn an_open_under_one_of_several_namespaces_is_that_namespaces() {
        let src = "namespace A\nopen M\nmodule X =\n    let a () = f ()\n\
                   namespace B\nopen N\nmodule Y =\n    let b () = f ()\n";
        let f = extract(src);
        let ns_b = src.find("namespace B").unwrap() as u32;
        let scopes: Vec<_> = f
            .imports
            .iter()
            .filter(|i| i.kind == "open")
            .map(|i| i.scope)
            .collect();
        assert!(scopes[0].is_some_and(|(_, e)| e <= ns_b), "{scopes:?}");
        assert!(
            scopes[1]
                .is_some_and(|(s, e)| s > ns_b && e as usize >= src.trim_end().len()),
            "{scopes:?}"
        );
        // One namespace: its opens reach the whole file.
        let one = extract("namespace A\nopen M\nmodule X =\n    let a () = f ()\n");
        assert!(one.imports.iter().all(|i| i.scope.is_none()));
    }
}
