//! JavaScript plugin — callable extraction.
//!
//! Handles:
//! * `function_declaration` / `generator_function_declaration`
//! * `arrow_function` and `function` in `variable_declarator`
//!   (named lambdas / arrow functions assigned to const/let/var)
//! * `method_definition` inside `class_body` (including
//!   constructor, get/set accessors, static methods)
//! * `call_expression` → RefRecord (bare identifier or
//!   member_expression)
//! * ESM imports: `import { x } from '...'`,
//!   `import * as ns from '...'`, `import x from '...'`
//! * CJS: `require('./...')` in destructuring patterns

/// View-ref kind of a class extending a computed value (`extends M(B)`).
pub const OPEN_BASE_KIND: &str = "ts-open-base";

use std::path::Path;

use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use tree_sitter::{Node, Tree};

use crate::LanguagePlugin;

#[derive(Debug)]
pub struct JavaScriptPlugin;

impl LanguagePlugin for JavaScriptPlugin {
    fn id(&self) -> &'static str {
        "javascript"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".js", ".mjs", ".cjs", ".jsx"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &["node", "nodejs"]
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            unreachable: true,
            attributes: true,
            impls: true,
            value_refs: true,
            ..Default::default()
        }
    }

    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_javascript::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "javascript");
        // The names this file is imported under (`@acme/core`, a tsconfig
        // `paths` alias), so a bare specifier can be told apart from a
        // dependency's.
        let manifest = super::manifest::js_module_manifest(path, ctx.tree_files());
        facts.packages = manifest.names;
        let own_package = manifest.own;
        let exported_as = manifest.exported_as;
        let grammar = crate::Grammar::new(&tree.language());
        let mut w = JsWalker::new(
            value_position_ctx(ctx, source),
            source,
            &grammar,
            &mut facts,
        );
        w.walk(tree.root_node());
        let assigned = std::mem::take(&mut w.assigned_requires);
        let mut built = std::mem::take(&mut w.built_fields);
        let js = std::mem::take(&mut w.names).finish(tree.root_node(), source, w.facts);
        let mut out = facts;
        scope_assigned_requires(&mut out, &assigned, tree, source);
        out.js = js;
        push_package_name(&mut out, own_package, exported_as);
        mark_default_exports(&mut out, tree.root_node(), source);
        // A script calls the namespaces of the TypeScript modules it
        // imports. A minified file gets no scope evidence, as elsewhere.
        if crate::longest_line_bytes(source) <= crate::MINIFIED_LINE_BYTES {
            super::ts_namespaces::hiding(tree.root_node(), source, &grammar, &mut out);
            super::vuex::collect(tree.root_node(), source, &mut out);
            built.extend(super::js_fields::built_by_functions(
                tree.root_node(),
                source,
            ));
            settle_built_fields(&mut out, built);
            note_stored(&mut out, tree.root_node(), source, &grammar);
        }
        if ctx.deadcode_signals {
            out.unreachable =
                super::cfg::unreachable_after_terminator(tree, &super::cfg::JS);
        }
        if ctx.deadcode_signals {
            out.dyn_uses = super::dynuse::extract(tree, source, "javascript");
            out.property_uses = super::js_properties::collect(tree, source);
        }
        out
    }
}

/// The extraction switches for the walk: reference sites are not
/// recorded in a minified file, which gets no parameter/local scope
/// evidence (`crate::MINIFIED_LINE_BYTES`), so a value-position name
/// there could not be told from a parameter.
pub(crate) fn value_position_ctx<'a>(
    ctx: &crate::ExtractCtx<'a>,
    source: &[u8],
) -> crate::ExtractCtx<'a> {
    if ctx.reference_sites
        && crate::longest_line_bytes(source) > crate::MINIFIED_LINE_BYTES
    {
        ctx.with_reference_sites(false)
    } else {
        *ctx
    }
}

/// Marks with [`cgg_core::DEFAULT_EXPORT_ATTR`] the callables the module
/// default-exports: the function itself (`export default function h`,
/// `export default h`, `module.exports = h`) or each function-valued member
/// of the object it exports (`export default { fetch() {…} }`, possibly
/// through `satisfies`/`as`, a parenthesis, or a top-level `const w = {…}`
/// named by `export default w` / `module.exports = w`).
pub(crate) fn mark_default_exports(facts: &mut FileFacts, root: Node, source: &[u8]) {
    let text = |n: Node| n.utf8_text(source).unwrap_or("");
    fn unwrap(mut n: Node<'_>) -> Node<'_> {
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
    // The exported values: a node, or a top-level name to look up.
    let mut values: Vec<Node> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut c = root.walk();
    for stmt in root.named_children(&mut c) {
        match stmt.kind() {
            "export_statement" => {
                let mut sc = stmt.walk();
                if !stmt.children(&mut sc).any(|n| n.kind() == "default") {
                    continue;
                }
                if let Some(d) = stmt.child_by_field_name("declaration") {
                    values.push(d);
                } else if let Some(v) = stmt.child_by_field_name("value") {
                    let v = unwrap(v);
                    if v.kind() == "identifier" {
                        names.push(text(v).to_string());
                    } else {
                        values.push(v);
                    }
                }
            }
            "expression_statement" => {
                let Some(a) = stmt
                    .named_child(0)
                    .filter(|a| a.kind() == "assignment_expression")
                else {
                    continue;
                };
                let left = a.child_by_field_name("left").map(text).unwrap_or("");
                if left != "module.exports" {
                    continue;
                }
                if let Some(v) = a.child_by_field_name("right").map(unwrap) {
                    if v.kind() == "identifier" {
                        names.push(text(v).to_string());
                    } else {
                        values.push(v);
                    }
                }
            }
            _ => {}
        }
    }
    if !names.is_empty() {
        let mut c = root.walk();
        for stmt in root.named_children(&mut c) {
            let decl = if stmt.kind() == "export_statement" {
                stmt.child_by_field_name("declaration")
            } else {
                Some(stmt)
            };
            let Some(decl) = decl else { continue };
            match decl.kind() {
                "function_declaration"
                | "generator_function_declaration"
                | "class_declaration" => {
                    if decl
                        .child_by_field_name("name")
                        .is_some_and(|n| names.iter().any(|x| x == text(n)))
                    {
                        values.push(decl);
                    }
                }
                "lexical_declaration" | "variable_declaration" => {
                    let mut dc = decl.walk();
                    for d in decl.named_children(&mut dc) {
                        if d.kind() != "variable_declarator" {
                            continue;
                        }
                        let named = d
                            .child_by_field_name("name")
                            .is_some_and(|n| names.iter().any(|x| x == text(n)));
                        if let (true, Some(v)) = (named, d.child_by_field_name("value")) {
                            values.push(unwrap(v));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    // The spans whose outermost definition is exported.
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for v in values {
        match v.kind() {
            "object" => {
                let mut oc = v.walk();
                for m in v.named_children(&mut oc) {
                    match m.kind() {
                        "method_definition" => spans.push((m.start_byte(), m.end_byte())),
                        "pair" => {
                            if let Some(val) = m.child_by_field_name("value").map(unwrap)
                                && matches!(
                                    val.kind(),
                                    "function_expression" | "function" | "arrow_function"
                                )
                            {
                                spans.push((m.start_byte(), m.end_byte()));
                            }
                        }
                        _ => {}
                    }
                }
            }
            "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "function"
            | "arrow_function" => spans.push((v.start_byte(), v.end_byte())),
            _ => {}
        }
    }
    if spans.is_empty() {
        return;
    }
    for (start, end) in spans {
        // The outermost definition inside the span (the member itself, not
        // a closure in its body).
        let best = facts
            .definitions
            .iter()
            .enumerate()
            .filter(|(_, d)| d.start_byte as usize >= start && d.end_byte as usize <= end)
            .min_by_key(|(_, d)| (d.start_byte, std::cmp::Reverse(d.end_byte)))
            .map(|(i, _)| i);
        if let Some(i) = best {
            let attrs = &mut facts.definitions[i].attributes;
            if !attrs.iter().any(|a| a == cgg_core::DEFAULT_EXPORT_ATTR) {
                attrs.push(cgg_core::DEFAULT_EXPORT_ATTR.to_string());
            }
        }
    }
}

/// `ViewRef::kind` of a Cypress custom command registration (see
/// `JsWalker::record_cypress_command`).
pub const CYPRESS_COMMAND_KIND: &str = "cypress-command";

/// The local name a `local-export` record gives an export cgg cannot
/// name (`export default createX()`): not an identifier, so it never
/// matches a definition, and the resolver reads it as "unknown".
pub(crate) const UNKNOWN_EXPORT: &str = "<value>";

/// The package the file belongs to (the nearest `package.json` /
/// `deno.json` name), after every real import and with the name in
/// `alias`, never `path`: it is where the file lives, not something it
/// depends on. The resolver finds a workspace package's root directory
/// through it.
pub(crate) fn push_package_name(
    facts: &mut FileFacts,
    name: Option<String>,
    exported_as: Vec<String>,
) {
    if let Some(name) = name {
        facts.imports.push(ImportRecord {
            scope: None,
            kind: "package-name".into(),
            path: String::new(),
            alias: name,
            site_line: 1,
            site_byte: 0,
        });
    }
    // The specifiers the package's `exports` map gives this file.
    for spec in exported_as {
        facts.imports.push(ImportRecord {
            scope: None,
            kind: "package-export".into(),
            path: String::new(),
            alias: spec,
            site_line: 1,
            site_byte: 0,
        });
    }
}

/// The span a declaration statement outside every function is visible
/// over: the file, for a statement of the program (exported, or `declare`d
/// ambient, too); a namespace's body for one written directly in it
/// (TypeScript `namespace N { … }`). `None` for a declaration inside a
/// function, a class or a block: the locals table covers those, and a
/// top-level block's binding is the block's.
fn module_level_scope(decl: Node) -> Option<Node> {
    let mut p = decl.parent()?;
    while matches!(p.kind(), "export_statement" | "ambient_declaration") {
        p = p.parent()?;
    }
    match p.kind() {
        "program" => Some(p),
        "statement_block"
            if p.parent()
                .is_some_and(|q| matches!(q.kind(), "internal_module" | "module")) =>
        {
            Some(p)
        }
        _ => None,
    }
}

/// A TypeScript computed type a declaration's annotation names, read as
/// what it stands for: `InstanceType<typeof C>` is `C`; `ReturnType<typeof
/// f>` is the bare call `f()`, whose declared return type the resolver
/// reads (`await f()` under `Awaited<…>`); `Awaited<Promise<T>>` and
/// `Awaited<T>` are `T`. `None` for anything else, a qualified operand
/// (`typeof ns.f`) included.
fn ts_computed_type(written: &str) -> Option<String> {
    // Marks a call marker read off an annotation: unread, it keeps the
    // annotation's old reading (the operator, which types nothing).
    const DECLARED: &str = cgg_core::facts::TS_DECLARED_CALL_MARKER;
    let generic = |t: &str| -> Option<(String, String)> {
        let t = t.trim();
        let (outer, rest) = t.split_once('<')?;
        let inner = rest.trim_end().strip_suffix('>')?;
        Some((outer.trim().to_string(), inner.trim().to_string()))
    };
    let ident = |t: &str| {
        !t.is_empty()
            && t.chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
            && !t.starts_with(|c: char| c.is_ascii_digit())
    };
    let typeof_operand = |t: &str| {
        t.strip_prefix("typeof ")
            .map(str::trim)
            .filter(|f| ident(f))
            .map(str::to_string)
    };
    let (outer, inner) = generic(written)?;
    match outer.as_str() {
        "ReturnType" => typeof_operand(&inner).map(|f| format!("{f}(){DECLARED}")),
        "InstanceType" => typeof_operand(&inner),
        "Awaited" => match generic(&inner) {
            Some((o, i)) if o == "ReturnType" => {
                typeof_operand(&i).map(|f| format!("await {f}(){DECLARED}"))
            }
            Some((o, i)) if o == "Promise" => {
                let t = i.split('<').next().unwrap_or(&i).trim();
                ident(t).then(|| t.to_string())
            }
            Some(_) => None,
            None => ident(&inner).then_some(inner),
        },
        _ => None,
    }
}

/// The bare call a declaration's value is (`f(…)`, `await f(…)`), as the
/// marker the resolver types from `f`'s declared return type: `f()` or
/// `await f()`. `None` for any other value (a member call `a.f()` among
/// them).
fn bare_call_marker(value: Node, source: &[u8]) -> Option<String> {
    let (call, awaited) = match value.kind() {
        "await_expression" => (value.named_child(0)?, true),
        _ => (value, false),
    };
    if call.kind() != "call_expression" {
        return None;
    }
    let f = call.child_by_field_name("function")?;
    if f.kind() != "identifier" || call.child_by_field_name("type_arguments").is_some() {
        return None;
    }
    let name = std::str::from_utf8(&source[f.byte_range()]).ok()?;
    Some(if awaited {
        format!("await {name}()")
    } else {
        format!("{name}()")
    })
}

pub(crate) struct JsWalker<'a> {
    source: &'a [u8],
    grammar: &'a crate::Grammar,
    /// Per-run extraction switches; see `crate::ExtractCtx`.
    ctx: crate::ExtractCtx<'a>,
    pub facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// How many entries of `scope` are TypeScript namespaces, not classes.
    /// Always the outermost: a namespace never sits inside a class.
    ns_depth: usize,
    /// TypeScript: the type the function around the walk is written to
    /// return, when it names one.
    returns: Option<(String, bool)>,
    /// `extends`/`implements` of the enclosing class, innermost last.
    bases: Vec<Vec<String>>,
    /// Names a `let`/`var` declared from a construction (`let t = new
    /// Svc()`): an assignment to one later is recorded as
    /// [`cgg_core::REASSIGNED_LOCAL`] (WS23).
    constructed_mutable: std::collections::HashSet<String>,
    /// File-level aliases of a registrar (`const f = useCopilotAction as
    /// any`), read at the program node: see `registrar::file_aliases`.
    registrar_aliases: std::collections::HashMap<String, String>,
    /// Start bytes of object methods minted as inline handlers
    /// (`tool({ async execute() {} })`): the handler record is the
    /// method's definition, so the walk does not record it twice.
    minted_methods: std::collections::HashSet<u32>,
    /// Class expressions still to be walked, by start byte, with the
    /// variable that holds each.
    held_classes: std::collections::HashMap<usize, String>,
    /// Whether the file is minified, once asked.
    minified: Option<bool>,
    /// Key paths already minted for options-object handlers in this file
    /// (`registrar::options_key_path`).
    minted_paths: std::collections::HashSet<String>,
    /// Indices into `facts.imports` of the `x = require('m')`
    /// assignments recorded: scoped after the walk to the local `x` they
    /// write, if any ([`scope_assigned_requires`]).
    pub(crate) assigned_requires: Vec<usize>,
    /// Each field a class builds, with where ([`settle_built_fields`]).
    pub(crate) built_fields: Vec<(cgg_core::BuiltField, Vec<u32>)>,
    /// Every name an assignment anywhere in the file writes (`x = …`,
    /// `x += …`, `[x] = …`): a module-level `let`/`var` constructed once
    /// and written again holds no one type ([`Self::finish_module_types`]).
    assigned_names: std::collections::HashSet<String>,
    /// Names the file gives a function member (`o.f = function () {…}`):
    /// an object used as a namespace, whatever it was built from.
    expando_names: std::collections::HashSet<String>,
    /// Module-level [`cgg_core::ModuleType`]s read off a construction (not
    /// an annotation), by index into `facts.module_types`: dropped after
    /// the walk when the binding is mutable and assigned again.
    constructed_module_types: Vec<usize>,
    /// TypeScript `import P = A.B;` aliases: `(alias, target, span)`, the
    /// span being the namespace body (or the file) the alias is declared
    /// in. A name written through the alias is written through the target.
    ns_aliases: Vec<(String, String, (usize, usize))>,
    /// The name each function of a module-level object literal goes by, by
    /// its start ([`super::js_objects`]).
    object_functions: std::collections::HashMap<u32, String>,
    /// The module-level objects the file uses as values too
    /// ([`cgg_core::HELD_OBJECT_ATTR`]).
    held_objects: std::collections::HashSet<String>,
    /// The names the file's object literals are bound to.
    object_heads: std::collections::HashSet<String>,
    /// The file may write a TypeScript namespace.
    writes_namespace: bool,
    /// What the file binds, for the names it only calls.
    pub(super) names: super::js_scope::Scope<'a>,
}

/// TypeScript `import P = A.B;` declarations at file or namespace level
/// (not `import x = require(…)`): `(alias, target, span of the enclosing
/// namespace body or file)`.
fn collect_ns_aliases(
    node: Node,
    span: (usize, usize),
    source: &[u8],
    out: &mut Vec<(String, String, (usize, usize))>,
) {
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        match child.kind() {
            "import_alias" => {
                let mut ic = child.walk();
                let parts: Vec<Node> = child.named_children(&mut ic).collect();
                if let [alias, target] = parts.as_slice()
                    && alias.kind() == "identifier"
                    && matches!(target.kind(), "identifier" | "nested_identifier")
                    && let (Ok(a), Ok(t)) = (
                        std::str::from_utf8(&source[alias.byte_range()]),
                        std::str::from_utf8(&source[target.byte_range()]),
                    )
                {
                    let t: String = t.chars().filter(|c| !c.is_whitespace()).collect();
                    out.push((a.to_string(), t, span));
                }
            }
            // A `namespace` statement parses as an expression statement.
            "export_statement" | "ambient_declaration" | "expression_statement" => {
                collect_ns_aliases(child, span, source, out)
            }
            "internal_module" | "module" => {
                if let Some(body) = child.child_by_field_name("body") {
                    let span = (body.start_byte(), body.end_byte());
                    collect_ns_aliases(body, span, source, out);
                }
            }
            _ => {}
        }
    }
}

impl<'a> JsWalker<'a> {
    /// `P.x` written through a TypeScript `import P = A.B;` in scope at
    /// `at`: `A.B.x`. Anything else is returned as written.
    fn through_ns_alias(&self, written: &str, at: usize) -> String {
        if self.ns_aliases.is_empty() {
            return written.to_string();
        }
        let end = written
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .unwrap_or(written.len());
        let (head, rest) = written.split_at(end);
        if !(rest.is_empty() || rest.starts_with('.')) {
            return written.to_string();
        }
        // The innermost declaration in scope.
        match self
            .ns_aliases
            .iter()
            .filter(|(a, _, (s, e))| a == head && *s <= at && at < *e)
            .min_by_key(|(_, _, (s, e))| e - s)
        {
            Some((_, target, _)) => format!("{target}{rest}"),
            None => written.to_string(),
        }
    }

    pub(crate) fn new(
        ctx: crate::ExtractCtx<'a>,
        source: &'a [u8],
        grammar: &'a crate::Grammar,
        facts: &'a mut FileFacts,
    ) -> Self {
        Self {
            source,
            grammar,
            ctx,
            facts,
            scope: Vec::new(),
            ns_depth: 0,
            returns: None,
            bases: Vec::new(),
            constructed_mutable: std::collections::HashSet::new(),
            registrar_aliases: std::collections::HashMap::new(),
            minted_methods: std::collections::HashSet::new(),
            held_classes: std::collections::HashMap::new(),
            minified: None,
            minted_paths: std::collections::HashSet::new(),
            assigned_requires: Vec::new(),
            built_fields: Vec::new(),
            assigned_names: std::collections::HashSet::new(),
            expando_names: std::collections::HashSet::new(),
            constructed_module_types: Vec::new(),
            ns_aliases: Vec::new(),
            object_functions: std::collections::HashMap::new(),
            held_objects: std::collections::HashSet::new(),
            object_heads: std::collections::HashSet::new(),
            writes_namespace: false,
            names: Default::default(),
        }
    }

    /// The registration around h3's `defineEventHandler(f)`: in
    /// `router.get("/x", defineEventHandler(f))` the wrapper only types `f`,
    /// which the call around it registers.
    fn h3_registration<'t>(&self, callee: &str, call: Node<'t>) -> Option<Node<'t>> {
        use cgg_core::frameworks::rules;
        if !rules::H3_HANDLER_WRAPPERS.contains(&callee)
            || !self
                .facts
                .imports
                .iter()
                .any(|i| rules::js_router_of(&i.path) == Some("h3"))
        {
            return None;
        }
        call.parent()
            .filter(|p| self.grammar.kind(*p) == "arguments")?
            .parent()
            .filter(|c| {
                self.grammar
                    .field(*c, "function")
                    .is_some_and(|f| self.grammar.kind(f) == "member_expression")
            })
    }

    /// The registrar a callee written through a file-level alias stands
    /// for; the callee itself otherwise.
    fn registrar_context(&self, callee: String, call: Node) -> String {
        // A chain split across lines (`angular.\n  module('m').\n
        // component`) is the same callee as the one-line form.
        let callee = if callee.contains(char::is_whitespace) {
            callee.split_whitespace().collect::<String>()
        } else {
            callee
        };
        if let Some(outer) = self.h3_registration(&callee, call)
            && let Some(f) = self.grammar.field(outer, "function")
        {
            return self.text(f).split_whitespace().collect();
        }
        match self.registrar_aliases.get(&callee) {
            Some(target) => target.clone(),
            // A call of an in-tree registrar wrapper registers through
            // the registrar it forwards to.
            None => match self
                .ctx
                .wrapper_registrar(&callee, call.start_byte() as u32)
            {
                Some(target) => target.to_string(),
                None => callee,
            },
        }
    }

    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }

    /// `const C = class { … }`: the variables of `node` that hold a class.
    /// Not in a minified file: its one-letter variables would give unrelated
    /// classes, in every bundle of the tree, the same few names.
    fn note_held_classes(&mut self, node: Node) {
        let mut c = node.walk();
        for d in node.named_children(&mut c) {
            if let Some(name) = self.grammar.field(d, "name")
                && self.grammar.kind(name) == "identifier"
                && let Some(class) = self.grammar.field(d, "value")
                && self.grammar.kind(class) == "class"
            {
                let source = self.source;
                if *self.minified.get_or_insert_with(|| {
                    crate::longest_line_bytes(source) > crate::MINIFIED_LINE_BYTES
                }) {
                    return;
                }
                let name = self.text(name).to_string();
                self.held_classes.insert(class.start_byte(), name);
            }
        }
    }

    /// A class extending a computed value (`extends Mixin(Base)`) inherits
    /// members no name records: noted as a [`OPEN_BASE_KIND`] view ref
    /// so a `this.<field>` call typed with it keeps its untyped reading
    /// (`cgg_resolve::type_hints::TsClassIndex`).
    fn record_open_base(&mut self, class: Node, name: &str) {
        let mut c = class.walk();
        let Some(heritage) = class
            .named_children(&mut c)
            .find(|n| self.grammar.kind(*n) == "class_heritage")
        else {
            return;
        };
        let mut stack = vec![heritage];
        let mut open = false;
        while let Some(n) = stack.pop() {
            if self.grammar.kind(n) == "call_expression" {
                open = true;
                break;
            }
            if self.grammar.kind(n) == "implements_clause" {
                continue;
            }
            let mut k = n.walk();
            stack.extend(n.named_children(&mut k));
        }
        if open {
            self.facts.view_refs.push(cgg_core::ViewRef {
                kind: OPEN_BASE_KIND.into(),
                name: name.to_string(),
                site_line: class.start_position().row as u32 + 1,
                site_byte: class.start_byte() as u32,
                detail: String::new(),
            });
        }
    }

    /// The mixins the class's `extends` calls ([`super::MIXIN_CALL`]) and the
    /// classes they are handed ([`super::MIXED_BASE`]), nested calls and
    /// `mix(Base).with(M)` included.
    fn mixed_bases(&self, class: Node) -> Vec<String> {
        let mut c = class.walk();
        let Some(heritage) = class
            .named_children(&mut c)
            .find(|n| self.grammar.kind(*n) == "class_heritage")
        else {
            return Vec::new();
        };
        let mut hc = heritage.walk();
        let written = heritage.named_children(&mut hc).next();
        // TypeScript wraps the base in an `extends_clause`.
        let base = written.and_then(|b| self.grammar.field(b, "value").or(Some(b)));
        let mut calls: Vec<Node> = base
            .filter(|b| self.grammar.kind(*b) == "call_expression")
            .into_iter()
            .collect();
        let mut out = Vec::new();
        while let Some(call) = calls.pop() {
            if let Some(f) = self.grammar.field(call, "function") {
                let name = self.grammar.field(f, "property").unwrap_or(f);
                if matches!(
                    self.grammar.kind(name),
                    "identifier" | "property_identifier"
                ) {
                    out.push(format!("{}{}", super::MIXIN_CALL, self.text(name)));
                }
            }
            let callee = self.grammar.field(call, "function").map(|f| {
                self.grammar
                    .field(f, "object")
                    .filter(|_| self.grammar.kind(f) == "member_expression")
                    .unwrap_or(f)
            });
            let args = self.grammar.field(call, "arguments");
            let mut ac = call.walk();
            let handed: Vec<Node> = args
                .into_iter()
                .flat_map(|a| a.named_children(&mut ac).collect::<Vec<_>>())
                .collect();
            calls.extend(
                callee
                    .into_iter()
                    .chain(handed.iter().copied())
                    .filter(|n| self.grammar.kind(*n) == "call_expression"),
            );
            for a in handed {
                let name = self.text(a);
                let last = name.rsplit('.').next().unwrap_or(name);
                if matches!(self.grammar.kind(a), "identifier" | "member_expression")
                    && cgg_core::looks_like_type_name(last)
                {
                    out.push(format!("{}{name}", super::MIXED_BASE));
                }
            }
        }
        out
    }

    /// TypeScript: the class's typed fields (`private repo: Repo;`,
    /// `cache = new Cache()`) and constructor parameter properties
    /// (`constructor(private readonly repo: Repo)`), and Angular
    /// `http = inject(HttpClient)`, as `this.<field>`
    /// local types of each of the class's own methods, so
    /// `this.repo.find()` is a call typed `Repo`. A field whose type is a
    /// union of several types, a function or a literal type is not
    /// recorded; one of `T[]` is an `Array`.
    fn record_this_fields(&mut self, class: Node, first_def: usize) {
        let Some(body) = self.grammar.field(class, "body") else {
            return;
        };
        let owner = self.scope.join(".");
        let lang = if self.facts.language == "typescript" {
            "typescript"
        } else {
            "javascript"
        };
        let type_of = |ann: Node, src: &[u8]| -> Option<String> {
            let raw = std::str::from_utf8(&src[ann.byte_range()]).ok()?;
            let raw = raw.trim_start_matches(':').trim();
            let mut t = cgg_core::declared_type(lang, raw)?.trim();
            let array = |t: &str| cgg_core::js_array_type(lang, t).map(String::from);
            if let Some(t) = array(t) {
                return Some(t);
            }
            // `Partial<T>`, `Readonly<T>`, `Pick<T, 'a'>`: T's members.
            for _ in 0..4 {
                let Some((outer, rest)) = t.split_once('<') else {
                    break;
                };
                if !cgg_core::stdlib::TS_MEMBER_PRESERVING_TYPES.contains(&outer.trim()) {
                    break;
                }
                let inner = rest.strip_suffix('>').unwrap_or(rest);
                t = inner.split(',').next().unwrap_or(inner).trim();
            }
            if let Some(t) = array(t) {
                return Some(t);
            }
            let t = t.split('<').next().unwrap_or(t).trim();
            let ok = !t.is_empty()
                && t.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                && t.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
            ok.then(|| t.to_string())
        };
        let mut fields: Vec<(String, String)> = Vec::new();
        // Types read only where they come from outside the tree
        // (`cgg_core::FIELD_VALUE_SUFFIX`).
        let mut built = constructed_fields(vec![body], self.source);
        let mut values: std::collections::BTreeMap<String, String> = built
            .iter()
            .map(|(f, (t, _))| (f.clone(), t.clone()))
            .collect();
        let mut c = body.walk();
        for m in body.named_children(&mut c) {
            match self.grammar.kind(m) {
                "public_field_definition" | "field_definition" => {
                    let Some(name) = self
                        .grammar
                        .field(m, "name")
                        .or_else(|| self.grammar.field(m, "property"))
                    else {
                        continue;
                    };
                    // `producer: ak.Producer`: `type_of` drops the namespace.
                    values.remove(self.text(name));
                    // `a;` and `a = null;` leave the type to what a method
                    // builds.
                    if self.grammar.field(m, "type").is_some()
                        || self
                            .grammar
                            .field(m, "value")
                            .is_some_and(|v| !self.is_nothing(v))
                    {
                        built.remove(self.text(name));
                    }
                    if let Some(q) = self.grammar.field(m, "type").and_then(|a| {
                        let raw = self.text(a).trim_start_matches(':').trim();
                        qualified_type(raw).map(str::to_string)
                    }) {
                        values.insert(self.text(name).to_string(), q);
                    }
                    // `ReturnType<typeof f>` and its kin (`ts_computed_type`).
                    let computed = self.grammar.field(m, "type").and_then(|a| {
                        let raw =
                            std::str::from_utf8(&self.source[a.byte_range()]).ok()?;
                        ts_computed_type(raw.trim_start_matches(':').trim())
                    });
                    let declared = computed.or_else(|| {
                        self.grammar
                            .field(m, "type")
                            .and_then(|a| type_of(a, self.source))
                    });
                    // `cache = new Cache()`.
                    let built = self
                        .grammar
                        .field(m, "value")
                        .filter(|v| self.grammar.kind(*v) == "new_expression")
                        .and_then(|v| self.grammar.field(v, "constructor"))
                        .filter(|k| {
                            matches!(
                                self.grammar.kind(*k),
                                "identifier" | "member_expression"
                            )
                        })
                        .map(|k| self.text(k).to_string());
                    // Angular `http = inject(HttpClient)`.
                    let injected = self
                        .grammar
                        .field(m, "value")
                        .filter(|v| self.grammar.kind(*v) == "call_expression")
                        .filter(|v| {
                            self.grammar
                                .field(*v, "function")
                                .is_some_and(|f| self.text(f) == "inject")
                        })
                        .and_then(|v| self.grammar.field(v, "arguments"))
                        .and_then(|a| a.named_child(0))
                        .filter(|k| self.grammar.kind(*k) == "identifier")
                        .map(|k| self.text(k).to_string());
                    if let Some(t) = declared.or(built).or(injected) {
                        fields.push((self.text(name).to_string(), t));
                    }
                }
                "method_definition"
                    if self
                        .grammar
                        .field(m, "name")
                        .is_some_and(|n| self.text(n) == "constructor") =>
                {
                    let Some(params) = self.grammar.field(m, "parameters") else {
                        continue;
                    };
                    let mut pc = params.walk();
                    for p in params.named_children(&mut pc) {
                        let mut kc = p.walk();
                        let property = p.children(&mut kc).any(|k| {
                            matches!(
                                self.grammar.kind(k),
                                "accessibility_modifier" | "readonly"
                            )
                        });
                        if !property {
                            continue;
                        }
                        let (Some(name), Some(ann)) = (
                            self.grammar.field(p, "pattern"),
                            self.grammar.field(p, "type"),
                        ) else {
                            continue;
                        };
                        if self.grammar.kind(name) == "identifier"
                            && let Some(t) = type_of(ann, self.source)
                        {
                            fields.push((self.text(name).to_string(), t));
                        }
                    }
                }
                _ => {}
            }
        }
        if !built.is_empty() {
            let methods = self.facts.definitions[first_def..].iter().filter(|d| {
                d.variant != DefVariant::StaticMethod
                    && d.qualified_name
                        .rsplit_once('.')
                        .is_some_and(|(o, _)| o == owner)
            });
            for d in methods {
                for (field, (class, sites)) in &built {
                    let field = cgg_core::BuiltField {
                        start_byte: d.start_byte,
                        end_byte: d.end_byte,
                        field: field.clone(),
                        class: class.clone(),
                    };
                    self.built_fields.push((field, sites.clone()));
                }
            }
        }
        if fields.is_empty() && values.is_empty() {
            return;
        }
        // The class's own record of its typed fields, read even when it
        // declares no method: a subclass inherits them
        // (`cgg_resolve::type_hints::inherit_member_fields`).
        // A call marker (`f()`, from `ReturnType<typeof f>`) is settled per
        // method by the resolver; it names no class here.
        for (f, t) in fields.iter().filter(|(_, t)| !t.contains("()")) {
            self.facts.field_types.push(cgg_core::FieldType {
                owner: owner.to_string(),
                field: f.clone(),
                type_name: t.clone(),
            });
        }
        let methods: Vec<u32> = self.facts.definitions[first_def..]
            .iter()
            .filter(|d| {
                d.qualified_name
                    .rsplit_once('.')
                    .is_some_and(|(o, _)| o == owner)
            })
            .map(|d| d.start_byte)
            .collect();
        for scope_byte in methods {
            for (f, t) in &fields {
                self.facts.local_types.push(cgg_core::LocalType {
                    var_name: format!("this.{f}"),
                    type_name: t.clone(),
                    scope_byte,
                    type_module: String::new(),
                });
            }
            for (f, t) in &values {
                self.facts.local_types.push(cgg_core::LocalType {
                    var_name: format!("this.{f}{}", cgg_core::FIELD_VALUE_SUFFIX),
                    type_name: t.clone(),
                    scope_byte,
                    type_module: String::new(),
                });
            }
        }
    }

    /// `null` or `undefined`.
    fn is_nothing(&self, v: Node) -> bool {
        matches!(self.grammar.kind(v), "null" | "undefined")
            || self.text(v) == "undefined"
    }

    fn qn(&self, simple: &str) -> String {
        if self.scope.is_empty() {
            simple.to_string()
        } else {
            format!("{}.{simple}", self.scope.join("."))
        }
    }

    pub(crate) fn walk(&mut self, node: Node) {
        if self.facts.language != "typescript" {
            return self.walk_node(node);
        }
        let kind = self.grammar.kind(node);
        self.record_typed_object(node, kind);
        // A `return` belongs to the innermost function.
        if !matches!(
            kind,
            "arrow_function"
                | "function_expression"
                | "function_declaration"
                | "method_definition"
                | "generator_function"
                | "generator_function_declaration"
        ) {
            return self.walk_node(node);
        }
        let own = self
            .grammar
            .field(node, "return_type")
            .and_then(|t| t.named_child(0))
            .and_then(|t| self.nominal_type(t));
        let outer = std::mem::replace(&mut self.returns, own);
        self.walk_node(node);
        self.returns = outer;
    }

    fn walk_node(&mut self, node: Node) {
        let kind = self.grammar.kind(node);
        self.names.note(node, kind, self.source);
        if kind == "program" && node.parent().is_none() {
            self.registrar_aliases =
                super::registrar::file_aliases(&self.ctx, node, self.source);
            if self.facts.language == "typescript" {
                let span = (node.start_byte(), node.end_byte());
                collect_ns_aliases(node, span, self.source, &mut self.ns_aliases);
                self.writes_namespace = std::str::from_utf8(self.source)
                    .is_ok_and(|s| s.contains("namespace ") || s.contains("module "));
            }
            self.record_module_objects(node);
            self.record_aura_object(node);
            if self.ctx.reference_sites {
                self.capture_value_positions(node);
            }
            self.walk_children(node);
            self.mark_held_functions();
            self.finish_module_types();
            return;
        }
        if self.ctx.reference_sites {
            self.capture_value_positions(node);
        }
        match kind {
            "function_declaration" | "generator_function_declaration" => {
                self.record_harness_config(node);
                self.record_function(node);
                self.walk_children(node);
                return;
            }
            // `abstract class` is its own node kind in TypeScript; it is a
            // class, and its members are owned by it.
            "class_declaration" | "class" | "abstract_class_declaration" => {
                let mut name = self
                    .grammar
                    .field(node, "name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                self.bases.push(super::attrs::base_types(node, self.source));
                // `const C = class { … }` is the class `C`; `const D = class
                // Named { … }` is known as `Named` to its own body alone, and
                // `D` has its members.
                if let Some(held) = self.held_classes.remove(&node.start_byte()) {
                    if name.is_empty() {
                        name = held;
                    } else if name != held {
                        let base = [name.clone()];
                        super::record_class_bases(self.facts, node, &held, &base);
                    }
                }
                if !name.is_empty() {
                    self.record_open_base(node, &name);
                    let mut bases = self.bases.last().cloned().unwrap_or_default();
                    bases.extend(self.mixed_bases(node));
                    super::record_class_bases(self.facts, node, &name, &bases);
                    self.scope.push(name);
                    let first_def = self.facts.definitions.len();
                    self.walk_children(node);
                    self.record_this_fields(node, first_def);
                    self.scope.pop();
                } else {
                    if let Some(body) = self.grammar.field(node, "body") {
                        let bases = self.bases.last().cloned().unwrap_or_default();
                        super::record_anonymous_body(self.facts, body, bases);
                    }
                    self.walk_children(node);
                }
                self.bases.pop();
                return;
            }
            "method_definition" => {
                if !self.minted_methods.contains(&(node.start_byte() as u32)) {
                    self.record_method(node);
                }
                self.walk_children(node);
                return;
            }
            // `handleClick = () => { … }` / `static make = function () { … }`
            // in a class body: a method held in a field, called as one
            // (`this.handleClick()`) and owning the calls in its body.
            "field_definition" | "public_field_definition" => {
                self.try_record_field_fn(node);
                self.walk_children(node);
                return;
            }
            // TypeScript `namespace A.B { … }` / `module A { … }`: a member
            // is named by its path (`A.B.f`). Not `declare module 'lib'`,
            // whose name is a module specifier.
            "internal_module" | "module" => {
                match super::ts_namespaces::written_path(node, self.source) {
                    Some(path) => {
                        self.scope.push(path);
                        self.ns_depth += 1;
                        self.walk_children(node);
                        self.ns_depth -= 1;
                        self.scope.pop();
                    }
                    None => self.walk_children(node),
                }
                return;
            }
            // TypeScript `interface I extends J { m(): void }`: a type
            // whose members are declarations. Owned like a class's, so a
            // call typed `I` binds to `I.m` — the declaration the
            // implementations below it are dispatched from.
            "interface_declaration" => {
                let name = self
                    .grammar
                    .field(node, "name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if name.is_empty() {
                    return;
                }
                self.bases.push(super::attrs::base_types(node, self.source));
                self.scope.push(name);
                self.walk_children(node);
                self.scope.pop();
                self.bases.pop();
                return;
            }
            // A member with no body: an interface's method, or an
            // `abstract` method of an abstract class. Not a method
            // signature inside an object type (`type T = { m(): void }`),
            // which belongs to no class.
            "method_signature" | "abstract_method_signature" => {
                let owned = kind == "abstract_method_signature"
                    || node
                        .parent()
                        .is_some_and(|p| self.grammar.kind(p) == "interface_body");
                if owned && !self.scope.is_empty() {
                    self.record_signature(node);
                }
                return;
            }
            "lexical_declaration" | "variable_declaration" => {
                self.record_harness_config(node);
                self.try_record_named_fn(node);
                self.try_record_require(node);
                self.record_local_types(node);
                self.note_held_classes(node);
                self.walk_children(node);
                return;
            }
            "assignment_expression" | "augmented_assignment_expression" => {
                if let Some(left) = self.grammar.field(node, "left") {
                    self.note_assigned_names(left);
                    if self.grammar.kind(left) == "member_expression"
                        && let Some(obj) = self
                            .grammar
                            .field(left, "object")
                            .filter(|o| self.grammar.kind(*o) == "identifier")
                        && self.grammar.field(node, "right").is_some_and(|r| {
                            matches!(
                                self.grammar.kind(r),
                                "function_expression" | "function" | "arrow_function"
                            )
                        })
                    {
                        self.expando_names.insert(self.text(obj).to_string());
                    }
                }
                if let Some(left) = self
                    .grammar
                    .field(node, "left")
                    .filter(|l| self.grammar.kind(*l) == "identifier")
                    .filter(|_| kind == "assignment_expression")
                {
                    let name = self.text(left).to_string();
                    if self.constructed_mutable.contains(&name) {
                        self.facts.local_types.push(cgg_core::LocalType {
                            var_name: name,
                            type_name: cgg_core::REASSIGNED_LOCAL.to_string(),
                            scope_byte: node.start_byte() as u32,
                            type_module: String::new(),
                        });
                    }
                }
            }
            "export_statement" => {
                // `export * as oak from "…/oak/mod.ts"` / `export { x } from
                // "m"` re-export a module, and are the only place some
                // modules name a dependency (Deno's `deps.ts` convention).
                if self.grammar.field(node, "source").is_some() {
                    self.record_import(node);
                    self.record_reexport(node);
                } else {
                    self.record_local_export(node);
                }
                // Walk into the exported declaration.
                self.walk_children(node);
                return;
            }
            "expression_statement" => {
                // Handle `exports.foo = function() {}` and
                // `module.exports.foo = function() {}` patterns (CJS).
                self.try_record_exports_assign(node);
                self.record_harness_config(node);
                self.try_record_require_assign(node);
                self.try_record_cjs_export(node);
                self.walk_children(node);
                return;
            }
            "import_statement" => {
                self.record_import(node);
                return;
            }
            // `<MDPreview value={…} />`: React renders the component, a
            // call cgg reads off the element's name.
            "jsx_opening_element" | "jsx_self_closing_element" => {
                self.record_jsx_element(node);
                self.walk_children(node);
                return;
            }
            "call_expression" | "new_expression" => {
                self.record_call(node);
                self.extract_named_fn_args(node);
                self.extract_inline_handler(node);
                self.walk_children(node);
                return;
            }
            "return_statement" | "pair" | "array" => {
                if kind == "pair" {
                    self.record_harness_config(node);
                }
                // return function name() {...} OR { key: function name() {...} }
                // OR ['$http', function Ctrl($http) {...}] (AngularJS DI)
                self.extract_named_fn_child(node);
                if kind == "pair" {
                    self.try_record_object_fn(node);
                }
                self.walk_children(node);
                return;
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// Test-runner configuration naming code the runner calls, recorded
    /// as a registration under the configuration key (test files only,
    /// config files included):
    ///
    /// - `globalSetup: "./setup.ts"` / `globalTeardown` (Jest, Vitest,
    ///   Playwright) names a module (shape F; Jest's `<rootDir>/` is the
    ///   config's directory);
    /// - Mocha's root-hook plugin: `mochaHooks = { beforeEach() {…} }`
    ///   names its methods, and an exported `mochaGlobalSetup` /
    ///   `mochaGlobalTeardown` function itself.
    fn record_harness_config(&mut self, node: Node) {
        if !self.ctx.test_file {
            return;
        }
        // (key, value) pairs this node binds.
        let mut bound: Vec<(String, Node)> = Vec::new();
        match self.grammar.kind(node) {
            "pair" => {
                if let (Some(k), Some(v)) = (
                    self.grammar.field(node, "key"),
                    self.grammar.field(node, "value"),
                ) {
                    let key = super::registrar::unquote(self.text(k));
                    bound.push((key, v));
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                let mut c = node.walk();
                for d in node.named_children(&mut c) {
                    if let (Some(n), Some(v)) = (
                        self.grammar.field(d, "name"),
                        self.grammar.field(d, "value"),
                    ) {
                        bound.push((self.text(n).to_string(), v));
                    }
                }
            }
            "function_declaration" | "generator_function_declaration" => {
                if let Some(n) = self.grammar.field(node, "name") {
                    bound.push((self.text(n).to_string(), node));
                }
            }
            "expression_statement" => {
                if let Some(a) = node
                    .named_child(0)
                    .filter(|a| self.grammar.kind(*a) == "assignment_expression")
                    && let (Some(l), Some(v)) = (
                        self.grammar.field(a, "left"),
                        self.grammar.field(a, "right"),
                    )
                    && self.grammar.kind(l) == "member_expression"
                    && let Some(p) = self.grammar.field(l, "property")
                {
                    bound.push((self.text(p).to_string(), v));
                }
            }
            _ => {}
        }
        for (key, value) in bound {
            let line = (value.start_position().row as u32) + 1;
            match key.as_str() {
                "globalSetup" | "globalTeardown" if self.grammar.kind(node) == "pair" => {
                    let strings: Vec<Node> = if self.grammar.kind(value) == "array" {
                        let mut c = value.walk();
                        value.named_children(&mut c).collect()
                    } else {
                        vec![value]
                    };
                    for s in strings {
                        if self.grammar.kind(s) != "string" {
                            continue;
                        }
                        let raw = super::registrar::unquote(self.text(s));
                        let path = match raw.strip_prefix("<rootDir>/") {
                            Some(rest) => format!("./{rest}"),
                            None => raw,
                        };
                        if !(path.starts_with("./") || path.starts_with("../")) {
                            continue;
                        }
                        self.facts.references.push(RefRecord {
                            name: path,
                            receiver_hint: cgg_core::STRING_REF_HINT.to_string(),
                            site_line: (s.start_position().row as u32) + 1,
                            site_byte: s.start_byte() as u32,
                            context: key.clone(),
                            ..RefRecord::default()
                        });
                    }
                }
                "mochaHooks" if self.grammar.kind(value) == "object" => {
                    let mut c = value.walk();
                    for m in value.named_children(&mut c) {
                        let name = match self.grammar.kind(m) {
                            "method_definition" => self.grammar.field(m, "name"),
                            "pair" => self
                                .grammar
                                .field(m, "value")
                                .filter(|v| self.grammar.kind(*v) == "identifier"),
                            "shorthand_property_identifier" => Some(m),
                            _ => None,
                        };
                        let Some(name) = name else { continue };
                        self.facts.references.push(RefRecord {
                            name: self.text(name).to_string(),
                            receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                            site_line: (m.start_position().row as u32) + 1,
                            site_byte: m.start_byte() as u32,
                            context: key.clone(),
                            ..RefRecord::default()
                        });
                    }
                }
                "mochaGlobalSetup" | "mochaGlobalTeardown"
                    if self.grammar.kind(node) != "pair"
                        && matches!(
                            self.grammar.kind(value),
                            "function_declaration"
                                | "generator_function_declaration"
                                | "arrow_function"
                                | "function_expression"
                                | "function"
                        ) =>
                {
                    self.facts.references.push(RefRecord {
                        name: key.clone(),
                        receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                        site_line: line,
                        site_byte: value.start_byte() as u32,
                        context: key.clone(),
                        ..RefRecord::default()
                    });
                }
                _ => {}
            }
        }
    }

    /// `const t = new Svc()`, `let t: Svc = …`, `var t = new Svc()`: a
    /// local's type, from its annotation (TypeScript) or else from a
    /// construction of a class written by its bare name. Recorded at the
    /// declaration; type propagation reads it only where the scope-spanned
    /// [`FileFacts::locals`] say that declaration is the binding in scope
    /// (WS23).
    fn record_local_types(&mut self, node: Node) {
        let mutable = !node
            .child(0)
            .is_some_and(|k| self.text(k) == "const" || self.text(k) == "using");
        let mut c = node.walk();
        let declarators: Vec<Node> = node
            .named_children(&mut c)
            .filter(|d| self.grammar.kind(*d) == "variable_declarator")
            .collect();
        for d in declarators {
            let Some(name) = self
                .grammar
                .field(d, "name")
                .filter(|n| self.grammar.kind(*n) == "identifier")
            else {
                continue;
            };
            let var_name = self.text(name).to_string();
            let annotated = self
                .grammar
                .field(d, "type")
                .and_then(|t| t.named_child(0))
                .map(|t| self.text(t).trim().to_string());
            // An array or string literal builds the builtin type, whose
            // methods (`xs.push`) are no in-tree class's.
            let constructed = || {
                let v = self.grammar.field(d, "value")?;
                match self.grammar.kind(v) {
                    "array" => return Some("Array".to_string()),
                    "string" | "template_string" => return Some("String".to_string()),
                    _ => {}
                }
                let ctor = Some(v)
                    .filter(|v| self.grammar.kind(*v) == "new_expression")
                    .and_then(|v| self.grammar.field(v, "constructor"))?;
                match self.grammar.kind(ctor) {
                    "identifier" => Some(self.text(ctor).to_string()),
                    // `new ns.Svc()` in a function: the class `ns` names,
                    // which the resolver reads only through a module import
                    // of `ns`. (A module binding of one stays untyped: the
                    // module pass reads those across files.)
                    "member_expression"
                        if module_level_scope(node).is_none()
                            && self.grammar.field(ctor, "object").is_some_and(|o| {
                                self.grammar.kind(o) == "identifier"
                            })
                            && self.grammar.field(ctor, "property").is_some_and(
                                |p| self.grammar.kind(p) == "property_identifier",
                            ) =>
                    {
                        Some(self.text(ctor).to_string())
                    }
                    _ => None,
                }
            };
            // Inside a function: a computed annotation (`ReturnType<typeof
            // f>`) or a bare call's result (`const c = getChannel()`), read
            // by the resolver from the function's declared return type.
            // (A module binding of either kind stays untyped.)
            let in_function = module_level_scope(node).is_none();
            let (type_name, by_construction) = match annotated {
                Some(t) => match ts_computed_type(&t).filter(|_| in_function) {
                    Some(c) => (c, false),
                    None => (t, false),
                },
                None => match constructed() {
                    Some(t) => (t, true),
                    None => match self
                        .grammar
                        .field(d, "value")
                        .filter(|_| in_function && self.facts.language == "typescript")
                        .and_then(|v| bare_call_marker(v, self.source))
                    {
                        Some(t) => (t, true),
                        None => continue,
                    },
                },
            };
            // `let s: P.Svc`, `new P.Svc()` through `import P = A.B;`.
            let type_name = self.through_ns_alias(&type_name, node.start_byte());
            if by_construction && mutable {
                self.constructed_mutable.insert(var_name.clone());
            }
            // Outside every function: the module's own binding, which a
            // function's body sees wherever none of its locals or
            // parameters is named the same (the resolver checks that).
            if let Some(scope) = module_level_scope(node)
                && crate::longest_line_bytes(self.source) <= crate::MINIFIED_LINE_BYTES
                && !(by_construction
                    && cgg_core::stdlib::PROXY_CONSTRUCTORS.contains(&type_name.as_str()))
            {
                if by_construction {
                    self.constructed_module_types
                        .push(self.facts.module_types.len());
                }
                self.facts.module_types.push(cgg_core::ModuleType {
                    var_name: var_name.clone(),
                    type_name: type_name.clone(),
                    decl_byte: node.start_byte() as u32,
                    start_byte: scope.start_byte() as u32,
                    end_byte: scope.end_byte() as u32,
                    mutable,
                });
            }
            // At the declaration statement, where the scope-spanned
            // binding of the name records its declaration.
            self.facts.local_types.push(cgg_core::LocalType {
                var_name,
                type_name,
                scope_byte: node.start_byte() as u32,
                type_module: String::new(),
            });
        }
    }

    /// The names an assignment's left side writes: an identifier, or the
    /// identifiers of a destructuring pattern (`[a, b] = …`, `({ a } =
    /// …)`). A member (`o.x = …`) writes no binding.
    fn note_assigned_names(&mut self, left: Node) {
        match self.grammar.kind(left) {
            "identifier" | "shorthand_property_identifier_pattern" => {
                self.assigned_names.insert(self.text(left).to_string());
            }
            "array_pattern"
            | "object_pattern"
            | "pair_pattern"
            | "rest_pattern"
            | "assignment_pattern"
            | "object_assignment_pattern"
            | "parenthesized_expression" => {
                let mut c = left.walk();
                let parts: Vec<Node> = left.named_children(&mut c).collect();
                for p in parts {
                    // `{ key: value }`: the key is a property name.
                    if self.grammar.kind(left) == "pair_pattern"
                        && self
                            .grammar
                            .field(left, "key")
                            .is_some_and(|k| k.id() == p.id())
                    {
                        continue;
                    }
                    self.note_assigned_names(p);
                }
            }
            _ => {}
        }
    }

    /// After the walk: a module-level `let`/`var` typed by the class it
    /// was constructed from, that the file assigns again anywhere (inside
    /// a function, or above the declaration), holds no one type, so it
    /// types nothing — as a function's reassigned local does
    /// ([`cgg_core::REASSIGNED_LOCAL`]). Nor does a construction the file
    /// hangs function members on (`var ns = new Object(); ns.f = function
    /// () {…}`): its calls are those members. An annotated one keeps its
    /// declared type.
    fn finish_module_types(&mut self) {
        let drop: std::collections::HashSet<usize> = self
            .constructed_module_types
            .iter()
            .copied()
            .filter(|&i| {
                let m = &self.facts.module_types[i];
                (m.mutable && self.assigned_names.contains(&m.var_name))
                    || self.expando_names.contains(&m.var_name)
            })
            .collect();
        if drop.is_empty() {
            return;
        }
        let mut i = 0;
        self.facts.module_types.retain(|_| {
            let keep = !drop.contains(&i);
            i += 1;
            keep
        });
    }

    /// Value positions, when the run records reference sites: a function
    /// named without being called. A call's argument (`xs.map(f)`,
    /// `setTimeout(cb)`), an array element, an object literal's value
    /// (`{ a: f }`, `{ f }`), a store (`o.cb = f`, `module.exports = f`,
    /// `const g = f`, a class field), a returned value (`return f`,
    /// `() => f`), `export default f` and a JSX attribute (`onClick={f}`).
    ///
    /// Each name is recorded the way the call it would be if invoked is —
    /// `f` bare, `this.m` through `this`, `ns.f` through a namespace or
    /// `require` import — marked `value_ref`, so what it resolves to is a
    /// reference edge. A member read through any other receiver is a
    /// property far more often than a method and is not recorded. Names
    /// no callable carries, and names a local or parameter binds at the
    /// site, are dropped before resolution (`value_refs::prune`).
    ///
    /// The walker visits arrays and object literals itself, so the
    /// positions below never descend into them: each element is recorded
    /// once, on the container's own turn.
    fn capture_value_positions(&mut self, node: Node) {
        let parent_kind = || node.parent().map(|p| self.grammar.kind(p)).unwrap_or("");
        match self.grammar.kind(node) {
            "arguments" => {
                let Some(call) = node.parent().filter(|p| {
                    matches!(self.grammar.kind(*p), "call_expression" | "new_expression")
                }) else {
                    return;
                };
                // A registrar verb's arguments were captured by
                // `registrar::capture` on the call's own turn.
                let callee = self
                    .grammar
                    .field(call, "function")
                    .or_else(|| self.grammar.field(call, "constructor"))
                    .map(|f| self.text(f).to_string())
                    .unwrap_or_default();
                // A curried test modifier's table (`it.each([{ send: f }])`)
                // is data capture skips: its values are read here.
                let modifier = cgg_core::frameworks::rules::HARNESS_CHAINED_ONLY
                    .contains(&super::registrar::last_segment(&callee))
                    && call.parent().is_some_and(|p| {
                        self.grammar.kind(p) == "call_expression"
                            && self
                                .grammar
                                .field(p, "function")
                                .is_some_and(|f| f.id() == call.id())
                    });
                if (!modifier
                    && super::registrar::admits_in(&self.ctx, &callee, self.source))
                    || super::registrar::curried_inner_admits(
                        &self.ctx,
                        call,
                        self.source,
                    )
                {
                    return;
                }
                let mut c = node.walk();
                let args: Vec<Node> = node.named_children(&mut c).collect();
                for a in args {
                    self.value_ref_in(a, 0);
                }
            }
            "array" => {
                let mut c = node.walk();
                let items: Vec<Node> = node.named_children(&mut c).collect();
                for i in items {
                    self.value_ref_in(i, 0);
                }
            }
            "pair" if parent_kind() == "object" => {
                if let Some(v) = self.grammar.field(node, "value") {
                    self.value_ref_in(v, 0);
                }
            }
            "shorthand_property_identifier" if parent_kind() == "object" => {
                self.push_value_ref(node, String::new());
            }
            "return_statement" => {
                if let Some(v) = node.named_child(0) {
                    self.value_ref_in(v, 0);
                }
            }
            "arrow_function" => {
                if let Some(b) = self
                    .grammar
                    .field(node, "body")
                    .filter(|b| self.grammar.kind(*b) != "statement_block")
                {
                    self.value_ref_in(b, 0);
                }
            }
            "assignment_expression" => {
                if let Some(v) = self.grammar.field(node, "right") {
                    self.value_ref_in(v, 0);
                }
            }
            "variable_declarator"
            | "field_definition"
            | "public_field_definition"
            | "export_statement" => {
                if let Some(v) = self.grammar.field(node, "value") {
                    self.value_ref_in(v, 0);
                }
            }
            // `` html`<b @click=${this._go}>` ``: the tag is handed the value.
            // An untagged template only prints it.
            "template_substitution"
                if node
                    .parent()
                    .and_then(|t| t.parent())
                    .is_some_and(|p| self.grammar.kind(p) == "call_expression") =>
            {
                if let Some(v) = node.named_child(0) {
                    self.value_ref_in(v, 0);
                }
            }
            "jsx_expression" if parent_kind() == "jsx_attribute" => {
                if let Some(v) = node.named_child(0) {
                    self.value_ref_in(v, 0);
                }
            }
            _ => {}
        }
    }

    /// The names one value expression stands for: itself, or the
    /// branches of `a ? f : g` / `f || g`, through parentheses,
    /// TypeScript's type-only wrappers (`f as H`, `f!`) and a bound
    /// function (`f.bind(x)`, `cgg_core::stdlib::JS_FUNCTION_VALUE_ADAPTERS`).
    fn value_ref_in(&mut self, v: Node, depth: u8) {
        if depth > 4 {
            return;
        }
        match self.grammar.kind(v) {
            "identifier" => self.push_value_ref(v, String::new()),
            "member_expression" => {
                let (Some(obj), Some(prop)) = (
                    self.grammar.field(v, "object"),
                    self.grammar.field(v, "property"),
                ) else {
                    return;
                };
                if self.own_value_read(v, prop) {
                    return;
                }
                let recv = match self.grammar.kind(obj) {
                    "this" => "this".to_string(),
                    "identifier" => {
                        let head = self.text(obj);
                        let namespace = self
                            .facts
                            .imports
                            .iter()
                            .any(|i| i.kind == "import" && i.alias == head);
                        if !namespace {
                            return;
                        }
                        head.to_string()
                    }
                    _ => return,
                };
                self.push_value_ref(prop, recv);
            }
            // `f.bind(x)` / `this.m.bind(this)`: the bound function is
            // the one the adapter is called on.
            "call_expression" => {
                let Some(target) = self
                    .grammar
                    .field(v, "function")
                    .filter(|f| self.grammar.kind(*f) == "member_expression")
                    .filter(|f| {
                        self.grammar.field(*f, "property").is_some_and(|p| {
                            cgg_core::stdlib::JS_FUNCTION_VALUE_ADAPTERS
                                .contains(&self.text(p))
                        })
                    })
                    .and_then(|f| self.grammar.field(f, "object"))
                else {
                    return;
                };
                self.value_ref_in(target, depth + 1);
            }
            "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression" => {
                if let Some(inner) = v.named_child(0) {
                    self.value_ref_in(inner, depth + 1);
                }
            }
            "ternary_expression" => {
                for field in ["consequence", "alternative"] {
                    if let Some(b) = self.grammar.field(v, field) {
                        self.value_ref_in(b, depth + 1);
                    }
                }
            }
            // `new CronJob(spec, function hourly() { … })`: a named
            // function written as the value is handed over, the same as
            // one named by an identifier.
            // The reference sits just before the function (the `(` or `,`
            // of the call, in the enclosing scope): on the name's own
            // token it would be the function referring to itself.
            "function_expression" | "function" | "generator_function" => {
                if let Some(n) = self.grammar.field(v, "name") {
                    let name = self.text(n).to_string();
                    if !name.is_empty() {
                        self.facts.references.push(RefRecord {
                            name,
                            site_line: (v.start_position().row as u32) + 1,
                            site_byte: (v.start_byte() as u32).saturating_sub(1),
                            value_ref: true,
                            ..Default::default()
                        });
                    }
                }
            }
            "binary_expression" => {
                let logical = self
                    .grammar
                    .field(v, "operator")
                    .is_some_and(|o| matches!(self.text(o), "||" | "&&" | "??"));
                if !logical {
                    return;
                }
                for field in ["left", "right"] {
                    if let Some(b) = self.grammar.field(v, field) {
                        self.value_ref_in(b, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }

    /// `api.save`, `Parser.to` as a value, `api` an object literal and
    /// `Parser` a namespace of the file: which function it names, if any,
    /// is settled later ([`FileFacts::js_value_reads`]).
    fn own_value_read(&mut self, v: Node, prop: Node) -> bool {
        if self.object_heads.is_empty() && !self.writes_namespace {
            return false;
        }
        let Some(mut path) = super::js_objects::path_of(v, self.source) else {
            return false;
        };
        let head = path[0];
        let object = self.object_heads.contains(head);
        if !object
            && (!self.writes_namespace
                || head == "this"
                || self.facts.imports.iter().any(|i| i.alias == head))
        {
            return false;
        }
        let name = path.pop().unwrap_or_default().to_string();
        self.facts.js_value_reads.push(RefRecord {
            name,
            receiver_hint: path.join("."),
            site_line: (prop.start_position().row as u32) + 1,
            site_byte: prop.start_byte() as u32,
            value_ref: true,
            ..Default::default()
        });
        true
    }

    /// Record `name_node` as a value reference through `recv`, on the
    /// name's own token, where no call starts.
    fn push_value_ref(&mut self, name_node: Node, recv: String) {
        let name = self.text(name_node).to_string();
        if name.is_empty() {
            return;
        }
        self.facts.references.push(RefRecord {
            property_read: false,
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
        let Some(name_node) = self.grammar.field(node, "name") else {
            return;
        };
        let simple = self.text(name_node).to_string();
        if simple.is_empty() {
            return;
        }
        let qn = self.qn(&simple);
        let (sl, el) = line_range(node);
        let preceding = super::attrs::collect_with_preceding_start(node, self.source);
        self.facts.definitions.push(DefRecord {
            simple_name: simple,
            qualified_name: qn,
            variant: DefVariant::FreeFunction,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes: preceding.0,
            decl_start: preceding.1,
            declared_return: self.return_annotation(node),
            ..Default::default()
        });
    }

    /// TypeScript: records an object literal the source writes a type for:
    /// its variable's or field's (`const j: Job = { … }`), a cast's
    /// (`{ … } as Job`, `satisfies Job`) or, for one that is returned, its
    /// function's.
    fn record_typed_object(&mut self, node: Node, kind: &str) {
        let annotated = |n: Node, field: &str| {
            self.grammar
                .field(n, field)
                .and_then(|t| t.named_child(0))
                .and_then(|t| self.nominal_type(t))
        };
        let (object, ty) = match kind {
            "variable_declarator" | "public_field_definition" => {
                (self.grammar.field(node, "value"), annotated(node, "type"))
            }
            "arrow_function" => (
                self.grammar.field(node, "body"),
                annotated(node, "return_type"),
            ),
            "as_expression" | "satisfies_expression" => (
                node.named_child(0),
                node.named_child(1).and_then(|t| self.nominal_type(t)),
            ),
            "return_statement" => (node.named_child(0), self.returns.clone()),
            _ => return,
        };
        let mut object = object;
        while let Some(o) =
            object.filter(|o| self.grammar.kind(*o) == "parenthesized_expression")
        {
            object = o.named_child(0);
        }
        let (Some(o), Some((ty, listed))) = (object, ty) else {
            return;
        };
        match self.grammar.kind(o) {
            "object" if !listed => {
                super::record_anonymous_body(self.facts, o, vec![ty]);
            }
            "array" if listed => {
                for e in o.named_children(&mut o.walk()) {
                    if self.grammar.kind(e) == "object" {
                        super::record_anonymous_body(self.facts, e, vec![ty.clone()]);
                    }
                }
            }
            _ => {}
        }
    }

    /// The type `ty` when it names one (`Job`, `ns.Job`, `Job<T>`), or the
    /// element type of an array of one (`Job[]`, `readonly Job[]`,
    /// `Array<Job>`) with `true`.
    fn nominal_type(&self, ty: Node) -> Option<(String, bool)> {
        match self.grammar.kind(ty) {
            "generic_type"
                if self.grammar.field(ty, "name").is_some_and(|n| {
                    matches!(self.text(n), "Array" | "ReadonlyArray")
                }) =>
            {
                let args = self.grammar.field(ty, "type_arguments")?;
                let (of, listed) = self.nominal_type(args.named_child(0)?)?;
                (!listed).then_some((of, true))
            }
            "type_identifier" | "nested_type_identifier" | "generic_type" => {
                Some((self.text(ty).to_string(), false))
            }
            "array_type" | "readonly_type" => {
                let (of, listed) = self.nominal_type(ty.named_child(0)?)?;
                let array = self.grammar.kind(ty) == "array_type";
                (array != listed).then_some((of, true))
            }
            _ => None,
        }
    }

    /// A TypeScript function's return type annotation as written, without
    /// the colon (`Promise<Store>` for `async function f(): Promise<Store>`);
    /// empty when none is written.
    /// A return type naming one of the function's own type parameters
    /// (`f<T>(): T`, `Promise<T>`) names no class and is left out.
    fn return_annotation(&self, func: Node) -> String {
        let Some(ret) = self.grammar.field(func, "return_type").map(|t| {
            self.text(t)
                .trim()
                .trim_start_matches(':')
                .trim()
                .to_string()
        }) else {
            return String::new();
        };
        let params: Vec<&str> = self
            .grammar
            .field(func, "type_parameters")
            .map(|tp| {
                let mut c = tp.walk();
                tp.named_children(&mut c)
                    .filter_map(|p| self.grammar.field(p, "name"))
                    .map(|n| self.text(n))
                    .collect()
            })
            .unwrap_or_default();
        let names_param = ret
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .any(|w| params.contains(&w));
        if names_param { String::new() } else { ret }
    }

    fn record_method(&mut self, node: Node) {
        let Some(name_node) = self.grammar.field(node, "name") else {
            return;
        };
        let named = self.object_functions.get(&(node.start_byte() as u32));
        let simple = match named {
            // `'save'() {}`: the key as code spells it.
            Some(_) => super::registrar::unquote(self.text(name_node)),
            None => self.text(name_node).to_string(),
        };
        if simple.is_empty() {
            return;
        }
        // Detect variant from node structure.
        let is_static = node
            .children(&mut node.walk())
            .any(|c| self.grammar.kind(c) == "static");
        let is_getter = node
            .children(&mut node.walk())
            .any(|c| self.grammar.kind(c) == "get");
        let is_setter = node
            .children(&mut node.walk())
            .any(|c| self.grammar.kind(c) == "set");
        let variant = if simple == "constructor" {
            DefVariant::Constructor
        } else if is_getter || is_setter {
            DefVariant::Property
        } else if is_static {
            DefVariant::StaticMethod
        } else {
            DefVariant::InherentMethod
        };
        // A method of a module-level object is named by the path that calls
        // it (`api.load`). Any other object's is no member of the namespace
        // around it: it has no owner, as at module level.
        let qn = if let Some(path) = named {
            path.clone()
        } else if self.scope.len() == self.ns_depth
            && node
                .parent()
                .is_some_and(|p| self.grammar.kind(p) == "object")
        {
            simple.clone()
        } else {
            self.qn(&simple)
        };
        self.record_object_member(node, node.start_byte(), &simple);
        let (sl, el) = line_range(node);
        let preceding = super::attrs::collect_with_preceding_start(node, self.source);
        self.facts.definitions.push(DefRecord {
            simple_name: simple,
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            // Deliberately no language-native token: the dead-code
            // capability table reads a non-empty `visibility` as "this
            // language extracts visibility", and only class members are
            // covered here — module-level visibility (`export`) is not.
            visibility: String::new(),
            vis: class_member_vis(node),
            // TypeScript decorators (`@Get('/users')`) are shape A and
            // carry the whole NestJS routing surface.
            attributes: super::attrs::with_override_marker(node, preceding.0),
            decl_start: preceding.1,
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    /// Where a method of an object literal sits, for the rules that read
    /// members by their place in an options object
    /// (`rules::OBJECT_MEMBERS`): Vue's `methods: { save() {} }`, a menu
    /// item's `{ label, click() {} }`. See [`crate::OBJECT_MEMBER_KIND`].
    /// `method` is the property, `start` the start of its function.
    fn record_object_member(&mut self, method: Node, start: usize, name: &str) {
        // As many objects as `computed: { total: { get() {} } }` needs.
        const LEVELS: usize = 3;
        let Some(mut obj) = method
            .parent()
            .filter(|p| self.grammar.kind(*p) == "object")
        else {
            return;
        };
        let mut levels: Vec<(String, Vec<String>)> = Vec::new();
        while levels.len() < LEVELS {
            let mut keys = Vec::new();
            let mut c = obj.walk();
            for m in obj.named_children(&mut c) {
                let key = match self.grammar.kind(m) {
                    "pair" => self.grammar.field(m, "key"),
                    "method_definition" => self.grammar.field(m, "name"),
                    "shorthand_property_identifier" => Some(m),
                    _ => None,
                };
                if let Some(k) = key {
                    keys.push(super::registrar::unquote(self.text(k)));
                }
            }
            let mut value = obj;
            let mut up = obj.parent();
            while let Some(p) = up.filter(|p| {
                matches!(
                    self.grammar.kind(*p),
                    "parenthesized_expression" | "as_expression" | "satisfies_expression"
                )
            }) {
                value = p;
                up = p.parent();
            }
            let held = |field: &str| {
                up.and_then(|p| self.grammar.field(p, field))
                    .is_some_and(|v| v.id() == value.id())
            };
            match up.map(|p| self.grammar.kind(p)) {
                Some("pair") if held("value") => {
                    let pair = up.expect("matched above");
                    let key = self
                        .grammar
                        .field(pair, "key")
                        .map(|k| super::registrar::unquote(self.text(k)))
                        .unwrap_or_default();
                    levels.push((key, keys));
                    match pair.parent().filter(|p| self.grammar.kind(*p) == "object") {
                        Some(o) => obj = o,
                        None => break,
                    }
                }
                Some("variable_declarator") if held("value") => {
                    let var = up
                        .and_then(|p| self.grammar.field(p, "name"))
                        .map(|n| self.text(n).to_string())
                        .unwrap_or_default();
                    levels.push((format!("={var}"), keys));
                    break;
                }
                _ => {
                    levels.push((String::new(), keys));
                    break;
                }
            }
        }
        if !cgg_core::frameworks::rules::object_member_is_read(
            name,
            levels.iter().map(|(k, _)| k.as_str()),
        ) {
            return;
        }
        let detail: Vec<String> = levels
            .iter()
            .map(|(k, keys)| format!("{k}\t{}", keys.join(",")))
            .collect();
        self.facts.view_refs.push(cgg_core::ViewRef {
            kind: crate::OBJECT_MEMBER_KIND.to_string(),
            name: name.to_string(),
            site_line: (method.start_position().row as u32) + 1,
            site_byte: start as u32,
            detail: detail.join("\n"),
        });
    }

    /// The file's module-level object literals ([`super::js_objects`]). A
    /// minified file gets no scope evidence, so none of its own.
    fn record_module_objects(&mut self, program: Node) {
        if crate::longest_line_bytes(self.source) > crate::MINIFIED_LINE_BYTES {
            return;
        }
        let found = super::js_objects::collect(program, self.source);
        self.held_objects = found.held;
        self.facts.js_objects = found.objects;
        self.object_heads = self
            .facts
            .js_objects
            .iter()
            .filter_map(|o| o.path.split('.').next())
            .filter(|h| !matches!(*h, "" | "default"))
            .map(str::to_string)
            .collect();
        self.object_functions = found.names;
        if !found.stores.is_empty() {
            self.facts.vuex = Some(Box::new(cgg_core::VuexFacts {
                stores: found.stores,
                ..Default::default()
            }));
        }
        // `const api = module.exports = { … }`.
        for (name, at) in found.exported {
            self.facts.imports.push(ImportRecord {
                scope: None,
                kind: "local-export".into(),
                path: String::new(),
                alias: format!("{name} as default"),
                site_line: self.source[..at as usize]
                    .iter()
                    .filter(|b| **b == b'\n')
                    .count() as u32
                    + 1,
                site_byte: at,
            });
        }
    }

    /// [`cgg_core::HELD_OBJECT_ATTR`] on the functions of the objects the
    /// file uses as values.
    fn mark_held_functions(&mut self) {
        if self.held_objects.is_empty() {
            return;
        }
        let starts: std::collections::HashSet<u32> = self
            .facts
            .js_objects
            .iter()
            .filter(|o| {
                let root = o.path.split('.').next().unwrap_or("");
                self.held_objects.contains(root)
            })
            .flat_map(|o| &o.members)
            .filter_map(|m| match m.value {
                // A framework's options are held by the framework.
                cgg_core::JsMemberValue::Function {
                    form: cgg_core::JsFunctionForm::Option,
                    ..
                } => None,
                cgg_core::JsMemberValue::Function { start, .. } => Some(start),
                _ => None,
            })
            .collect();
        for d in &mut self.facts.definitions {
            if starts.contains(&d.start_byte) {
                d.attributes.push(cgg_core::HELD_OBJECT_ATTR.to_string());
            }
        }
    }

    /// `save: () => {…}`, `del: function () {…}` in a module-level object
    /// literal: a function its key names, as `save() {…}` is. A function
    /// with a name of its own is recorded under that
    /// ([`Self::extract_named_fn_child`]). The definition is the function,
    /// not the property, so that a pass minting a handler for the same body
    /// finds it.
    fn try_record_object_fn(&mut self, pair: Node) {
        let Some(value) = self.grammar.field(pair, "value") else {
            return;
        };
        let start = value.start_byte() as u32;
        let Some(path) = self.object_functions.get(&start).cloned() else {
            return;
        };
        if !super::js_objects::is_function(self.grammar.kind(value))
            || (self.grammar.kind(value) != "generator_function"
                && self.grammar.field(value, "name").is_some())
        {
            return;
        }
        let simple = self
            .grammar
            .field(pair, "key")
            .map(|k| super::registrar::unquote(self.text(k)))
            .unwrap_or_default();
        self.record_object_member(pair, value.start_byte(), &simple);
        let (sl, el) = line_range(value);
        let preceding = super::attrs::collect_with_preceding_start(pair, self.source);
        self.facts.definitions.push(DefRecord {
            simple_name: simple,
            qualified_name: path,
            variant: DefVariant::InherentMethod,
            start_line: sl,
            end_line: el,
            start_byte: start,
            end_byte: value.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(pair)),
            attributes: preceding.0,
            decl_start: preceding.1,
            declared_return: self.return_annotation(value),
            ..Default::default()
        });
    }

    /// A class field whose value is a function (`handler = () => {…}`,
    /// `static make = function () {…}`): recorded as the method it is
    /// used as, spanning the field so the calls in its body are its own.
    /// A field holding anything else, or named by a computed key, is not
    /// a callable.
    fn try_record_field_fn(&mut self, node: Node) {
        // A namespace around an unnamed class is no owner.
        if node.parent().map(|p| self.grammar.kind(p)) != Some("class_body")
            || self.scope.len() == self.ns_depth
        {
            return;
        }
        let Some(name_node) = self
            .grammar
            .field(node, "name")
            .or_else(|| self.grammar.field(node, "property"))
            .filter(|n| {
                matches!(
                    self.grammar.kind(*n),
                    "property_identifier" | "private_property_identifier"
                )
            })
        else {
            return;
        };
        let Some(value) = self.grammar.field(node, "value") else {
            return;
        };
        if !matches!(
            self.grammar.kind(value),
            "arrow_function" | "function_expression" | "function" | "generator_function"
        ) {
            return;
        }
        let simple = self.text(name_node).to_string();
        if simple.is_empty() {
            return;
        }
        let is_static = node
            .children(&mut node.walk())
            .any(|c| self.grammar.kind(c) == "static");
        let qn = self.qn(&simple);
        let (sl, el) = line_range(node);
        let preceding = super::attrs::collect_with_preceding_start(node, self.source);
        self.facts.definitions.push(DefRecord {
            simple_name: simple,
            qualified_name: qn,
            variant: if is_static {
                DefVariant::StaticMethod
            } else {
                DefVariant::InherentMethod
            },
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            vis: class_member_vis(node),
            attributes: super::attrs::with_override_marker(node, preceding.0),
            decl_start: preceding.1,
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    /// A bodiless member declaration: an interface method or an abstract
    /// method. Tagged `abstract` so duck-typed fan-out prefers the
    /// implementations, as it does a Python `@abstractmethod`.
    fn record_signature(&mut self, node: Node) {
        let Some(name_node) = self.grammar.field(node, "name") else {
            return;
        };
        let simple = self.text(name_node).to_string();
        if simple.is_empty() {
            return;
        }
        let qn = self.qn(&simple);
        let (sl, el) = line_range(node);
        let (mut attributes, decl_start) =
            super::attrs::collect_with_preceding_start(node, self.source);
        attributes.push("abstract".to_string());
        // A member of a `declare global`/`declare module`/`declare
        // namespace` block describes a type implemented outside the tree.
        if std::iter::successors(node.parent(), |n| n.parent())
            .any(|n| self.grammar.kind(n) == "ambient_declaration")
        {
            attributes.push(cgg_core::AMBIENT_DECLARATION.to_string());
        }
        self.facts.definitions.push(DefRecord {
            simple_name: simple,
            qualified_name: qn,
            variant: DefVariant::TraitMethod,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            // Interface members are public; an abstract method says.
            vis: if self.grammar.kind(node) == "method_signature" {
                cgg_core::Vis::Public
            } else {
                class_member_vis(node)
            },
            attributes,
            decl_start,
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    fn try_record_exports_assign(&mut self, node: Node) {
        // Handle various CJS patterns:
        // `exports.foo = function() {}`
        // `obj.method = function name() {}`
        // `req.get = req.header = function header() {}` (chained)
        let child = node.child(0);
        let Some(child) = child else { return };
        if self.grammar.kind(child) != "assignment_expression" {
            return;
        }
        self.extract_assignment_fn(child);
    }

    fn extract_assignment_fn(&mut self, node: Node) {
        let Some(left) = self.grammar.field(node, "left") else {
            return;
        };
        let Some(right) = self.grammar.field(node, "right") else {
            return;
        };

        // If RHS is another assignment, recurse (chained: a = b = function(){})
        if self.grammar.kind(right) == "assignment_expression" {
            self.extract_assignment_fn(right);
        }

        // Check if RHS is a function
        if !matches!(
            self.grammar.kind(right),
            "arrow_function"
                | "function_expression"
                | "function"
                | "assignment_expression"
        ) {
            return;
        }
        // For chained assignments, the function is in the inner one
        let func_node = if self.grammar.kind(right) == "assignment_expression" {
            self.grammar.field(right, "right").filter(|r| {
                matches!(
                    self.grammar.kind(*r),
                    "arrow_function" | "function_expression" | "function"
                )
            })
        } else {
            Some(right)
        };
        let Some(_) = func_node else { return };

        if self.grammar.kind(left) != "member_expression" {
            return;
        }
        let prop = self
            .grammar
            .field(left, "property")
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        if prop.is_empty() {
            return;
        }
        let qn = self.qn(&prop);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: prop,
            qualified_name: qn,
            variant: DefVariant::FreeFunction,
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

    fn try_record_named_fn(&mut self, node: Node) {
        // `const foo = (x) => ...` or `const foo = function() {}`
        let mut c = node.walk();
        for child in node.children(&mut c) {
            if self.grammar.kind(child) != "variable_declarator" {
                continue;
            }
            let Some(name_node) = self.grammar.field(child, "name") else {
                continue;
            };
            if self.grammar.kind(name_node) != "identifier" {
                continue;
            }
            let Some(value) = self.grammar.field(child, "value") else {
                continue;
            };
            if !matches!(
                self.grammar.kind(value),
                "arrow_function" | "function_expression" | "generator_function"
            ) {
                continue;
            }
            let simple = self.text(name_node).to_string();
            if simple.is_empty() {
                continue;
            }
            let qn = self.qn(&simple);
            let (sl, el) = line_range(child);
            self.facts.definitions.push(DefRecord {
                simple_name: simple,
                qualified_name: qn,
                variant: DefVariant::FreeFunction,
                start_line: sl,
                end_line: el,
                start_byte: child.start_byte() as u32,
                end_byte: child.end_byte() as u32,
                signature_hint: super::extract_signature(self.text(child)),
                visibility: String::new(),
                attributes: Vec::new(),
                declared_return: self.return_annotation(value),
                ..Default::default()
            });
        }
    }

    /// `sails = require('sails')` — a `require` assigned to a variable
    /// declared earlier (commonly inside `try { … }` so a missing optional
    /// dependency can be reported). Same import as the declaration form.
    fn try_record_require_assign(&mut self, node: Node) {
        let Some(expr) = node.named_child(0) else {
            return;
        };
        if self.grammar.kind(expr) != "assignment_expression" {
            return;
        }
        let (Some(left), Some(right)) = (
            self.grammar.field(expr, "left"),
            self.grammar.field(expr, "right"),
        ) else {
            return;
        };
        if self.grammar.kind(left) != "identifier"
            || self.grammar.kind(right) != "call_expression"
        {
            return;
        }
        if self.grammar.field(right, "function").map(|f| self.text(f)) != Some("require")
        {
            return;
        }
        let Some(args) = self.grammar.field(right, "arguments") else {
            return;
        };
        let mut c = args.walk();
        let path = args
            .children(&mut c)
            .find(|a| self.grammar.kind(*a) == "string")
            .map(|a| {
                self.text(a)
                    .trim_matches(|c| c == '\'' || c == '"')
                    .to_string()
            });
        let Some(path) = path.filter(|p| !p.is_empty()) else {
            return;
        };
        self.assigned_requires.push(self.facts.imports.len());
        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: "import".into(),
            path,
            alias: self.text(left).to_string(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
        });
    }

    fn try_record_require(&mut self, node: Node) {
        // `const foo = require('./mod')` or `const { bar } = require('./mod')`
        //
        // Inside a function the binding is a local: `const`/`let` in scope
        // in its block, `var` in its function. At the top of the module it
        // is the whole file's.
        let scope = if self.grammar.kind(node) == "lexical_declaration" {
            super::import_scope(node, &["statement_block", "class_static_block"])
        } else {
            super::import_scope(node, JS_FUNCTION_KINDS)
        };
        let mut c = node.walk();
        for child in node.children(&mut c) {
            if self.grammar.kind(child) != "variable_declarator" {
                continue;
            }
            let Some(value) = self.grammar.field(child, "value") else {
                continue;
            };
            // `const { save } = await import('./mod')` binds the same names.
            let loaded = match self.grammar.kind(value) {
                "await_expression" => value.named_child(0),
                _ => Some(value),
            };
            let Some(call) =
                loaded.filter(|v| self.grammar.kind(*v) == "call_expression")
            else {
                continue;
            };
            let func = self.grammar.field(call, "function");
            let loader = if call == value { "require" } else { "import" };
            if func.map(|f| self.text(f)) != Some(loader) {
                // `const app = require('fastify')()`: the module is loaded
                // and called in place, and nothing here names it.
                self.record_called_require(func, node);
                continue;
            }
            // Extract the path from arguments
            let args = self.grammar.field(call, "arguments");
            let path = args.and_then(|a| {
                let count = a.child_count();
                for i in 0..count {
                    let arg = a.child(i as u32).unwrap();
                    if self.grammar.kind(arg) == "string" {
                        return Some(
                            self.text(arg)
                                .trim_matches(|c| c == '\'' || c == '"')
                                .to_string(),
                        );
                    }
                }
                None
            });
            let Some(path) = path else { continue };
            if path.is_empty() {
                continue;
            }

            let Some(name_node) = self.grammar.field(child, "name") else {
                continue;
            };
            match self.grammar.kind(name_node) {
                "identifier" => {
                    // `const foo = require('./mod')` -> namespace import
                    let alias = self.text(name_node).to_string();
                    self.facts.imports.push(ImportRecord {
                        scope,
                        kind: "import".into(),
                        path,
                        alias,
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                    });
                }
                "object_pattern" => {
                    // `const { bar, baz } = require('./mod')` -> from-import
                    let mut names = Vec::new();
                    let mut ic = name_node.walk();
                    for prop in name_node.children(&mut ic) {
                        match self.grammar.kind(prop) {
                            "shorthand_property_identifier_pattern" => {
                                names.push(self.text(prop).to_string());
                            }
                            "pair_pattern" => {
                                let Some(v) = self.grammar.field(prop, "value") else {
                                    continue;
                                };
                                let local = self.text(v);
                                // `{ save: store }`: as an ES import
                                // writes it.
                                let key = self.grammar.field(prop, "key").filter(|k| {
                                    self.grammar.kind(*k) == "property_identifier"
                                        && self.grammar.kind(v) == "identifier"
                                });
                                names.push(match key {
                                    Some(k) => format!("{} as {local}", self.text(k)),
                                    None => local.to_string(),
                                });
                            }
                            _ => {}
                        }
                    }
                    if !names.is_empty() {
                        self.facts.imports.push(ImportRecord {
                            scope,
                            kind: "from-import".into(),
                            path,
                            alias: names.join(", "),
                            site_line: (node.start_position().row as u32) + 1,
                            site_byte: node.start_byte() as u32,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    /// The package a declaration calls as it loads it
    /// (`require('fastify')({ logger: true })`), recorded like a
    /// side-effect import: it proves what the file uses and binds no name.
    /// Not a module of the tree's own, whose edges a name must carry.
    fn record_called_require(&mut self, func: Option<Node>, node: Node) {
        let Some(call) = func.filter(|f| self.grammar.kind(*f) == "call_expression")
        else {
            return;
        };
        if self.grammar.field(call, "function").map(|f| self.text(f)) != Some("require") {
            return;
        }
        let Some(arg) = self
            .grammar
            .field(call, "arguments")
            .and_then(|a| a.named_child(0))
            .filter(|a| self.grammar.kind(*a) == "string")
        else {
            return;
        };
        let path = self.unquote(arg);
        if path.is_empty() || path.starts_with(['.', '/']) {
            return;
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

    fn record_import(&mut self, node: Node) {
        // TypeScript `import x = require('./m')`: the binding and the
        // specifier both sit inside the clause, not on the statement.
        if let Some(clause) = node
            .children(&mut node.walk())
            .find(|n| self.grammar.kind(*n) == "import_require_clause")
        {
            let alias = clause
                .children(&mut clause.walk())
                .find(|n| self.grammar.kind(*n) == "identifier")
                .map(|n| self.text(n).to_string())
                .unwrap_or_default();
            let path = self
                .grammar
                .field(clause, "source")
                .map(|n| self.unquote(n))
                .unwrap_or_default();
            if !alias.is_empty() && !path.is_empty() {
                self.facts.imports.push(ImportRecord {
                    scope: None,
                    kind: "import".into(),
                    path,
                    alias,
                    site_line: (node.start_position().row as u32) + 1,
                    site_byte: node.start_byte() as u32,
                });
            }
            return;
        }
        let source_node = self.grammar.field(node, "source").or_else(|| {
            // Fallback: find the string child directly.
            let count = node.child_count();
            for i in 0..count {
                let child = node.child(i as u32).unwrap();
                if self.grammar.kind(child) == "string" {
                    return Some(child);
                }
            }
            None
        });
        let Some(source_node) = source_node else {
            return;
        };
        let raw = self.text(source_node);
        let path = raw.trim_matches(|c| c == '\'' || c == '"').to_string();
        if path.is_empty() {
            return;
        }

        // Collect imported names from import_clause.
        let clause = node
            .children(&mut node.walk())
            .find(|n| self.grammar.kind(*n) == "import_clause");
        let Some(clause) = clause else {
            // Side-effect import: `import './polyfill'`
            self.facts.imports.push(ImportRecord {
                scope: None,
                kind: "import".into(),
                path,
                alias: String::new(),
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
            });
            return;
        };

        let mut names: Vec<(String, String)> = Vec::new(); // (local, original)
        let mut c = clause.walk();
        for child in clause.children(&mut c) {
            match self.grammar.kind(child) {
                "identifier" => {
                    // default import: `import foo from '...'`
                    let name = self.text(child).to_string();
                    names.push((name, "default".to_string()));
                }
                "namespace_import" => {
                    // `import * as ns from '...'`
                    let alias = self
                        .grammar
                        .field(child, "name")
                        .or_else(|| {
                            child
                                .children(&mut child.walk())
                                .find(|n| self.grammar.kind(*n) == "identifier")
                        })
                        .map(|n| self.text(n).to_string())
                        .unwrap_or_default();
                    if !alias.is_empty() {
                        self.facts.imports.push(ImportRecord {
                            scope: None,
                            kind: "import".into(),
                            path: path.clone(),
                            alias,
                            site_line: (node.start_position().row as u32) + 1,
                            site_byte: node.start_byte() as u32,
                        });
                    }
                }
                "named_imports" => {
                    let mut ic = child.walk();
                    for spec in child.children(&mut ic) {
                        if self.grammar.kind(spec) != "import_specifier" {
                            continue;
                        }
                        let orig = self
                            .grammar
                            .field(spec, "name")
                            .map(|n| self.text(n).to_string())
                            .unwrap_or_default();
                        let local = self
                            .grammar
                            .field(spec, "alias")
                            .map(|n| self.text(n).to_string())
                            .unwrap_or_else(|| orig.clone());
                        if !orig.is_empty() {
                            names.push((local, orig));
                        }
                    }
                }
                _ => {}
            }
        }

        // Emit from-import records for named imports.
        if !names.is_empty() {
            let items: String = names
                .iter()
                .map(|(local, orig)| {
                    if local == orig {
                        orig.clone()
                    } else {
                        format!("{orig} as {local}")
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            self.facts.imports.push(ImportRecord {
                scope: None,
                kind: "from-import".into(),
                path,
                alias: items,
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
            });
        }
    }

    /// A string literal's text without its quotes.
    fn unquote(&self, n: Node) -> String {
        self.text(n)
            .trim_matches(|c| c == '\'' || c == '"' || c == '`')
            .to_string()
    }

    /// `export * from './m'`, `export * as ns from './m'`, `export { a, b
    /// as c } from './m'`: names this module provides that live in
    /// another one. Recorded as a `re-export` import (the plain `import`
    /// record above keeps the dependency visible) so the resolver can
    /// follow a call through a barrel file to the module that defines
    /// it. `alias` is `*`, `* as ns`, or the specifier list.
    fn record_reexport(&mut self, node: Node) {
        let Some(path) = self
            .grammar
            .field(node, "source")
            .map(|n| self.unquote(n))
            .filter(|p| !p.is_empty())
        else {
            return;
        };
        let mut alias = String::new();
        let mut star = false;
        let mut c = node.walk();
        for child in node.children(&mut c) {
            match self.grammar.kind(child) {
                "*" => star = true,
                "namespace_export" => {
                    let name = child
                        .children(&mut child.walk())
                        .filter(|n| n.is_named())
                        .last()
                        .map(|n| self.unquote(n))
                        .unwrap_or_default();
                    if !name.is_empty() {
                        alias = format!("* as {name}");
                    }
                }
                "export_clause" => alias = self.export_specifiers(child),
                _ => {}
            }
        }
        if alias.is_empty() && star {
            alias = "*".to_string();
        }
        if alias.is_empty() {
            return;
        }
        self.push_reexport(node, path, alias);
    }

    /// The specifiers of an `export { … }` clause as `name` / `name as
    /// alias`, comma-joined.
    fn export_specifiers(&self, clause: Node) -> String {
        let mut items: Vec<String> = Vec::new();
        let mut c = clause.walk();
        let kids: Vec<Node> = clause.children(&mut c).collect();
        for (i, spec) in kids.iter().enumerate() {
            if self.grammar.kind(*spec) != "export_specifier" {
                continue;
            }
            let name = self
                .grammar
                .field(*spec, "name")
                .map(|n| self.unquote(n))
                .unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            // A reserved word as the exported name (`export { del as
            // delete }`) ends the specifier at `del`; the grammar reads `as
            // delete` as an ERROR (or bare tokens) after it.
            let alias = self
                .grammar
                .field(*spec, "alias")
                .map(|n| self.unquote(n))
                .filter(|a| !a.is_empty())
                .or_else(|| {
                    let next = kids.get(i + 1)?;
                    let rest = match self.grammar.kind(*next) {
                        // `ERROR "as delete"`.
                        "ERROR" => self
                            .text(*next)
                            .trim()
                            .strip_prefix("as")?
                            .trim()
                            .to_string(),
                        "as" => self.text(*kids.get(i + 2)?).trim().to_string(),
                        _ => return None,
                    };
                    let ok = !rest.is_empty()
                        && rest
                            .chars()
                            .all(|c| c.is_alphanumeric() || c == '_' || c == '$');
                    ok.then_some(rest)
                });
            match alias {
                Some(alias) if alias != name => items.push(format!("{name} as {alias}")),
                _ => items.push(name),
            }
        }
        items.join(", ")
    }

    /// Names this module exports under a different name than it defines
    /// them, or as its default: `export { a, b as c }`, `export default
    /// foo`, `export default function foo() {}`. Recorded as a
    /// `local-export` (empty path) — `local` or `local as exported` —
    /// so an import of `c` or of the default can be followed to the
    /// definition this file holds.
    fn record_local_export(&mut self, node: Node) {
        let mut c = node.walk();
        let children: Vec<Node> = node.children(&mut c).collect();
        let mut alias = String::new();
        if let Some(clause) = children
            .iter()
            .find(|n| self.grammar.kind(**n) == "export_clause")
        {
            alias = self.export_specifiers(*clause);
        } else if children.iter().any(|n| self.grammar.kind(*n) == "default") {
            let name = self
                .grammar
                .field(node, "declaration")
                .and_then(|d| self.grammar.field(d, "name"))
                .or_else(|| {
                    self.grammar
                        .field(node, "value")
                        .filter(|v| self.grammar.kind(*v) == "identifier")
                })
                .map(|n| self.text(n).to_string())
                .or_else(|| {
                    // `export default new Api()`.
                    self.grammar
                        .field(node, "value")
                        .and_then(|v| self.constructed_class(v))
                })
                // A value cgg cannot name (`export default createX()`,
                // an anonymous function, an object): the resolver must
                // not take a miss through it as proof of absence.
                .unwrap_or_else(|| UNKNOWN_EXPORT.to_string());
            alias = format!("{name} as default");
        } else if let Some(eq) =
            children.iter().position(|n| self.grammar.kind(*n) == "=")
        {
            // TypeScript `export = value`: CommonJS `module.exports`.
            let value = children[eq + 1..].iter().find(|n| n.is_named());
            match value {
                Some(v) if self.grammar.kind(*v) == "identifier" => {
                    alias = format!("{} as default", self.text(*v));
                }
                Some(v) => {
                    if let Some(name) = self.constructed_class(*v) {
                        alias = format!("{name} as default");
                    } else if let Some(path) = self.required_path(*v) {
                        self.push_reexport(node, path, "*, default".to_string());
                        return;
                    } else {
                        alias = format!("{UNKNOWN_EXPORT} as default");
                    }
                }
                None => {}
            }
        }
        if alias.is_empty() {
            return;
        }
        self.push_local_export(node, alias);
    }

    fn push_local_export(&mut self, node: Node, alias: String) {
        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: "local-export".into(),
            path: String::new(),
            alias,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
        });
    }

    /// CommonJS exports: `module.exports = foo`, `module.exports = { a,
    /// b: c }`, `module.exports = require('./m')`, `exports.k = v`,
    /// `module.exports.k = require('./m')`. The same `local-export` /
    /// `re-export` records the ES forms produce. A function assigned to
    /// `module.exports` is already a definition named `exports` (see
    /// `extract_assignment_fn`), and is the module's default.
    fn try_record_cjs_export(&mut self, node: Node) {
        let Some(expr) = node.named_child(0) else {
            return;
        };
        if self.grammar.kind(expr) != "assignment_expression" {
            return;
        }
        let (Some(left), Some(right)) = (
            self.grammar.field(expr, "left"),
            self.grammar.field(expr, "right"),
        ) else {
            return;
        };
        if self.grammar.kind(left) != "member_expression" {
            return;
        }
        let object = self.grammar.field(left, "object");
        let property = self
            .grammar
            .field(left, "property")
            .map(|p| self.text(p).to_string())
            .unwrap_or_default();
        if self.is_module_exports(left) {
            // `module.exports = …`: the module's default value.
            match self.grammar.kind(right) {
                "identifier" => {
                    let name = self.text(right).to_string();
                    self.push_local_export(node, format!("{name} as default"));
                }
                "function_expression"
                | "function"
                | "arrow_function"
                | "generator_function" => {
                    self.push_local_export(node, "exports as default".to_string());
                }
                "class" => {
                    if let Some(n) = self.grammar.field(right, "name") {
                        let name = self.text(n).to_string();
                        self.push_local_export(node, format!("{name} as default"));
                    }
                }
                // `module.exports = new SettingsHelpers(…)`: an instance,
                // whose members are its class's.
                "new_expression" => {
                    if let Some(name) = self.constructed_class(right) {
                        self.push_local_export(node, format!("{name} as default"));
                    }
                }
                "object" => {
                    let mut items: Vec<String> = Vec::new();
                    let mut c = right.walk();
                    for prop in right.children(&mut c) {
                        match self.grammar.kind(prop) {
                            // `{ ...require('./a') }`: every export of
                            // `./a`; any other spread is unreadable.
                            "spread_element" => {
                                let required = prop
                                    .named_child(0)
                                    .and_then(|v| self.required_path(v));
                                match required {
                                    Some(path) => {
                                        self.push_reexport(node, path, "*".to_string())
                                    }
                                    None => {
                                        items.push(format!("{UNKNOWN_EXPORT} as default"))
                                    }
                                }
                            }
                            "shorthand_property_identifier" => {
                                items.push(self.text(prop).to_string());
                            }
                            "pair" => {
                                let key = self
                                    .grammar
                                    .field(prop, "key")
                                    .map(|k| self.unquote(k))
                                    .unwrap_or_default();
                                let Some(value) = self.grammar.field(prop, "value")
                                else {
                                    continue;
                                };
                                if key.is_empty() {
                                    continue;
                                }
                                if self.grammar.kind(value) == "identifier" {
                                    let v = self.text(value).to_string();
                                    if v == key {
                                        items.push(v);
                                    } else {
                                        items.push(format!("{v} as {key}"));
                                    }
                                } else if let Some(path) = self.required_path(value) {
                                    self.push_reexport(node, path, format!("* as {key}"));
                                }
                            }
                            _ => {}
                        }
                    }
                    if !items.is_empty() {
                        self.push_local_export(node, items.join(", "));
                    }
                }
                _ => {
                    if let Some(path) = self.required_path(right) {
                        // `module.exports = require('./m')`: `./m`'s
                        // names, and its value (`module.exports = new
                        // Store()` there) as this module's.
                        self.push_reexport(node, path, "*, default".to_string());
                    } else {
                        // `module.exports = makeThing()`: a value cgg
                        // cannot read.
                        self.push_local_export(
                            node,
                            format!("{UNKNOWN_EXPORT} as default"),
                        );
                    }
                }
            }
            return;
        }
        // `exports.k = …` / `module.exports.k = …`.
        let on_exports = object.is_some_and(|o| {
            (self.grammar.kind(o) == "identifier" && self.text(o) == "exports")
                || self.is_module_exports(o)
        });
        if !on_exports || property.is_empty() {
            return;
        }
        if self.grammar.kind(right) == "identifier" {
            let v = self.text(right).to_string();
            if v != property {
                self.push_local_export(node, format!("{v} as {property}"));
            }
        } else if let Some(path) = self.required_path(right) {
            self.push_reexport(node, path, format!("* as {property}"));
        }
    }

    /// The class a `new Klass(…)` expression constructs, when it is named
    /// by a plain identifier.
    fn constructed_class(&self, n: Node) -> Option<String> {
        if self.grammar.kind(n) != "new_expression" {
            return None;
        }
        let ctor = self.grammar.field(n, "constructor")?;
        (self.grammar.kind(ctor) == "identifier").then(|| self.text(ctor).to_string())
    }

    /// `module.exports` as an expression.
    fn is_module_exports(&self, n: Node) -> bool {
        self.grammar.kind(n) == "member_expression"
            && self
                .grammar
                .field(n, "object")
                .is_some_and(|o| self.text(o) == "module")
            && self
                .grammar
                .field(n, "property")
                .is_some_and(|p| self.text(p) == "exports")
    }

    /// The specifier of a `require('…')` call.
    fn required_path(&self, n: Node) -> Option<String> {
        if self.grammar.kind(n) != "call_expression"
            || self.grammar.field(n, "function").map(|f| self.text(f)) != Some("require")
        {
            return None;
        }
        let args = self.grammar.field(n, "arguments")?;
        let mut c = args.walk();
        let s = args
            .children(&mut c)
            .find(|a| self.grammar.kind(*a) == "string")?;
        Some(self.unquote(s)).filter(|p| !p.is_empty())
    }

    fn push_reexport(&mut self, node: Node, path: String, alias: String) {
        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: "re-export".into(),
            path,
            alias,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
        });
    }

    fn extract_named_fn_child(&mut self, node: Node) {
        // Find any named function_expression direct child
        let count = node.child_count();
        for i in 0..count as u32 {
            let Some(child) = node.child(i) else { continue };
            if self.grammar.kind(child) != "function_expression"
                && self.grammar.kind(child) != "function"
            {
                continue;
            }
            let name = self
                .grammar
                .field(child, "name")
                .map(|n| self.text(n).to_string())
                .unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let qn = self.qn(&name);
            let (sl, el) = (
                (child.start_position().row as u32) + 1,
                (child.end_position().row as u32) + 1,
            );
            self.facts.definitions.push(DefRecord {
                simple_name: name,
                qualified_name: qn,
                variant: DefVariant::FreeFunction,
                start_line: sl,
                end_line: el,
                start_byte: child.start_byte() as u32,
                end_byte: child.end_byte() as u32,
                signature_hint: super::extract_signature(self.text(child)),
                visibility: String::new(),
                attributes: Vec::new(),
                ..Default::default()
            });
        }
    }

    fn extract_named_fn_args(&mut self, node: Node) {
        // defineGetter(obj, 'name', function name() {...})
        // or any call with a named function_expression argument
        let args = self.grammar.field(node, "arguments");
        let Some(args) = args else { return };
        let count = args.child_count();
        for i in 0..count as u32 {
            let Some(arg) = args.child(i) else { continue };
            if self.grammar.kind(arg) != "function_expression"
                && self.grammar.kind(arg) != "function"
            {
                continue;
            }
            // Check if the function has a name
            let name = self
                .grammar
                .field(arg, "name")
                .map(|n| self.text(n).to_string())
                .unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let qn = self.qn(&name);
            let (sl, el) = (
                (arg.start_position().row as u32) + 1,
                (arg.end_position().row as u32) + 1,
            );
            self.facts.definitions.push(DefRecord {
                simple_name: name,
                qualified_name: qn,
                variant: DefVariant::FreeFunction,
                start_line: sl,
                end_line: el,
                start_byte: arg.start_byte() as u32,
                end_byte: arg.end_byte() as u32,
                signature_hint: super::extract_signature(self.text(arg)),
                visibility: String::new(),
                attributes: Vec::new(),
                ..Default::default()
            });
        }
    }

    /// A JSX element naming a component (`<UserCard />`, `<UI.Button>`)
    /// is a call of that component by the renderer, recorded as one. A
    /// lowercase name (`<div>`) is a DOM element, and a namespaced one
    /// (`<svg:rect>`) is markup: neither names a function.
    fn record_jsx_element(&mut self, node: Node) {
        let Some(name_node) = self.grammar.field(node, "name") else {
            return;
        };
        let written = self.text(name_node).trim().to_string();
        if written.contains(':') || written.is_empty() {
            return;
        }
        let (recv, name) = match written.rsplit_once('.') {
            Some((r, n)) => (r.to_string(), n.to_string()),
            None => (String::new(), written.clone()),
        };
        // A component's name is capitalized, bare (`<UserCard>`) or through
        // a namespace (`<UI.Button>`); `<div>` and framer-motion's
        // `<motion.div>` are DOM elements.
        let component = name.starts_with(|c: char| c.is_ascii_uppercase());
        if !component {
            return;
        }
        self.facts.references.push(RefRecord {
            property_read: false,
            name,
            receiver_hint: recv,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            ..Default::default()
        });
    }

    /// A Salesforce Aura controller or helper: a file whose one statement
    /// is a parenthesized object literal, `({ doInit: function (cmp) {…},
    /// … })`. The framework calls each function-valued key by name, so
    /// each is a callable named by its key.
    fn record_aura_object(&mut self, program: Node) {
        let mut c = program.walk();
        let stmts: Vec<Node> = program
            .named_children(&mut c)
            .filter(|n| self.grammar.kind(*n) != "comment")
            .collect();
        let [stmt] = stmts.as_slice() else {
            return;
        };
        let Some(paren) = stmt.named_child(0).filter(|n| {
            self.grammar.kind(*stmt) == "expression_statement"
                && self.grammar.kind(*n) == "parenthesized_expression"
        }) else {
            return;
        };
        let Some(obj) = paren
            .named_child(0)
            .filter(|n| self.grammar.kind(*n) == "object")
        else {
            return;
        };
        if super::aura_self::is_helper(&self.facts.path) {
            self.facts.aura_self_calls = super::aura_self::calls(obj, self.source);
        }
        let mut oc = obj.walk();
        for pair in obj.named_children(&mut oc) {
            let (key, func) = match self.grammar.kind(pair) {
                "pair" => (
                    self.grammar.field(pair, "key"),
                    self.grammar.field(pair, "value"),
                ),
                "method_definition" => (self.grammar.field(pair, "name"), Some(pair)),
                _ => continue,
            };
            let (Some(key), Some(func)) = (key, func) else {
                continue;
            };
            if !matches!(
                self.grammar.kind(func),
                "function_expression"
                    | "function"
                    | "arrow_function"
                    | "method_definition"
            ) {
                continue;
            }
            let name = self.unquote(key);
            if name.is_empty() {
                continue;
            }
            let (sl, el) = line_range(func);
            self.facts.definitions.push(DefRecord {
                simple_name: name.clone(),
                qualified_name: self.qn(&name),
                variant: DefVariant::FreeFunction,
                start_line: sl,
                end_line: el,
                start_byte: func.start_byte() as u32,
                end_byte: func.end_byte() as u32,
                signature_hint: super::extract_signature(self.text(func)),
                visibility: String::new(),
                attributes: Vec::new(),
                ..Default::default()
            });
        }
    }

    fn record_call(&mut self, node: Node) {
        // `f()` names the callee under `function`; `new C()` names it
        // under `constructor`. `new Worker('./w.js')` is the only
        // reference to a worker module anywhere, so missing the second
        // form leaves that whole file with no caller.
        let Some(func) = self
            .grammar
            .field(node, "function")
            .or_else(|| self.grammar.field(node, "constructor"))
        else {
            return;
        };
        let mut typed_receiver = false;
        let mut shaped: Option<String> = None;
        let (name, recv) = match self.grammar.kind(func) {
            "identifier" => (self.text(func).to_string(), String::new()),
            "member_expression" => {
                let obj_node = self.grammar.field(func, "object");
                let obj = obj_node
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                // `(f).m()`, `(o as Foo).m()`, `(<Foo>o).m()`, `new Foo().m()`,
                // `(await p).m()`: the value or the type the receiver's
                // shape stands for (`crate::receiver`).
                if let Some(o) = obj_node {
                    let lang = self.facts.language.clone();
                    let p = crate::receiver::peel(&lang, o, self.source);
                    match p.type_name() {
                        Some(t) => {
                            typed_receiver = true;
                            shaped = Some(t);
                        }
                        None if p.node.id() != o.id() => {
                            shaped = Some(self.text(p.node).to_string());
                        }
                        None => {}
                    }
                }
                let prop = self
                    .grammar
                    .field(func, "property")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                (prop, obj)
            }
            // `api['load']()` is `api.load()`.
            "subscript_expression" => {
                let key = self.grammar.field(func, "index").map(|k| self.text(k));
                let key = key.and_then(|k| {
                    let k = k.trim_matches(['"', '\'']);
                    let ident = k.starts_with(|c: char| !c.is_ascii_digit())
                        && k.chars().all(|c| c.is_alphanumeric() || "_$".contains(c));
                    (ident && self.grammar.field(func, "index")?.kind() == "string")
                        .then(|| k.to_string())
                });
                let (Some(key), Some(object)) = (key, self.grammar.field(func, "object"))
                else {
                    return;
                };
                (key, self.text(object).to_string())
            }
            // `super(…)` in a derived class's constructor: the base's
            // constructor, reached through the base chain.
            "super" => ("constructor".to_string(), "super".to_string()),
            _ => return,
        };
        if name.is_empty() {
            return;
        }
        if let Some(loaded) = awaited_module(&recv) {
            shaped = Some(loaded);
        }
        // `P.f()` / `new P()` through `import P = A.B;`: `A.B.f()`.
        let (name, recv) =
            if self.ns_aliases.is_empty() || typed_receiver || shaped.is_some() {
                (name, recv)
            } else if recv.is_empty() {
                let full = self.through_ns_alias(&name, node.start_byte());
                match full.rsplit_once('.') {
                    Some((r, n)) => (n.to_string(), r.to_string()),
                    None => (name, recv),
                }
            } else {
                (name, self.through_ns_alias(&recv, node.start_byte()))
            };
        let context = if recv.is_empty() {
            name.clone()
        } else {
            format!("{recv}.{name}")
        };
        // TypeScript overloads by parameter count (WS28): the arguments
        // passed, `None` with a spread, whose count the source does not
        // show.
        let arity = (self.facts.language == "typescript")
            .then(|| match self.grammar.field(node, "arguments") {
                Some(args) => {
                    let mut c = args.walk();
                    let kids: Vec<Node> = args
                        .named_children(&mut c)
                        .filter(|n| !self.grammar.kind(*n).contains("comment"))
                        .collect();
                    (!kids
                        .iter()
                        .any(|k| self.grammar.kind(*k) == "spread_element"))
                    .then_some(kids.len() as u32)
                }
                // `new Foo` without a list passes nothing.
                None => (self.grammar.kind(node) == "new_expression").then_some(0),
            })
            .flatten();
        self.facts.references.push(RefRecord {
            property_read: false,
            name,
            receiver_hint: shaped.unwrap_or(recv),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            typed_receiver,
            arity,
            ..Default::default()
        });
        // Shape B/E: `app.get('/x', listUsers)` and
        // `new Worker('./w.js')`. Both put the handler in argument
        // position, where the callee alone says nothing.
        let context = self.registrar_context(context, node);
        let extra = super::registrar::capture(&self.ctx, node, self.source, &context);
        extra.into_facts(self.facts);
    }

    /// Shape C — an anonymous handler written in place.
    ///
    /// The body is already reachable, so this adds no edge the graph was
    /// missing. It exists so the *route* has something to point at:
    /// `POST /admin/users` is the fact a reader wants, and roughly two
    /// thirds of Express handlers are written anonymously.
    ///
    /// Gated on the registration shape so ordinary callbacks — `.map(x
    /// => …)`, promise chains, `setTimeout` — mint nothing.
    /// A Cypress command registration (`Cypress.Commands.add("login", f)`,
    /// `overwrite("visit", (orig, url) => …)`), recorded as a
    /// [`CYPRESS_COMMAND_KIND`] view ref named by the command, its detail
    /// the handler: `handler=<name>` for a function named in place (a
    /// named function expression or an identifier), `closure=<byte>` for
    /// an anonymous one, which `extract_inline_handler` mints as
    /// `handler_at_<line>`. Only a literal command name is read.
    fn record_cypress_command(&mut self, call: Node) {
        let Some(args) = self.grammar.field(call, "arguments") else {
            return;
        };
        let mut c = args.walk();
        let named: Vec<Node> = args.named_children(&mut c).collect();
        let Some(command) = named
            .first()
            .and_then(|n| super::registrar::string_within(*n, self.source))
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        // The handler is the last argument (`add(name, options, fn)`).
        let Some(handler) = named.iter().skip(1).last().copied() else {
            return;
        };
        let detail = match self.grammar.kind(handler) {
            "identifier" => format!("handler={}", self.text(handler)),
            "function_expression" | "function" | "generator_function" => {
                match self.grammar.field(handler, "name") {
                    Some(n) => format!("handler={}", self.text(n)),
                    None => format!("closure={}", handler.start_byte()),
                }
            }
            "arrow_function" => format!("closure={}", handler.start_byte()),
            _ => return,
        };
        let verb = self
            .text(self.grammar.field(call, "function").unwrap_or(call))
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_string();
        self.facts.view_refs.push(cgg_core::ViewRef {
            kind: CYPRESS_COMMAND_KIND.to_string(),
            name: command,
            site_line: (call.start_position().row as u32) + 1,
            site_byte: call.start_byte() as u32,
            detail: format!("verb={verb}\n{detail}"),
        });
    }

    fn extract_inline_handler(&mut self, node: Node) {
        let Some(func) = self
            .grammar
            .field(node, "function")
            .or_else(|| self.grammar.field(node, "constructor"))
        else {
            return;
        };
        // A curried registration (`app.get("/x")(async (req) => …)`): the
        // outer call hands over the closures, under the inner call's verb
        // and route.
        let curried = (self.grammar.kind(func) == "call_expression")
            .then(|| self.grammar.field(func, "function"))
            .flatten();
        let context =
            self.registrar_context(self.text(curried.unwrap_or(func)).to_string(), node);
        // A call of a registrar wrapper: the registrar was admitted where
        // the wrapper calls it.
        let wrapped = super::registrar::through_wrapper(
            &self.ctx,
            curried.and(Some(func)).unwrap_or(node),
            self.source,
            &context,
        )
        .is_some();
        // `Cypress.Commands.add("login", fn)`: the command `cy.login()`
        // runs, named for the exact link `cgg_resolve::frameworks::cypress`
        // makes, its inline function minted like a handler's.
        let cypress = curried.is_none()
            && cgg_core::stdlib::cypress_command_verb(&context).is_some();
        if cypress {
            self.record_cypress_command(node);
        }
        // `describe('...', () => {})` has exactly the shape of a route
        // registration. Gating on the verb is what keeps a test suite
        // from minting a synthesized handler per block — four thousand
        // of them on TypeORM, none of which any rule could use.
        if !cypress
            && (!super::registrar::admits_call(
                &self.ctx,
                &context,
                curried.and(Some(func)).unwrap_or(node),
                self.source,
            ) || !super::registrar::named_registration_ok(
                self.ctx.language,
                &context,
                curried.and(Some(func)).unwrap_or(node),
                self.source,
            ))
        {
            return;
        }
        if curried.is_none()
            && !wrapped
            && !self.ctx.bare_only_verb_admitted(
                &context,
                &self.facts.imports,
                &self.facts.path,
            )
        {
            return;
        }
        let Some(mut route) = super::registrar::is_registration_shape(node, self.source)
        else {
            return;
        };
        // A curried test modifier (`test.each(table)("adds %i", fn)`) has
        // no route of its own: the outer call's description is the route.
        if curried.is_some() {
            let inner = super::registrar::route_of(func, self.source);
            if !inner.is_empty() {
                route = inner;
            }
        }
        if route.is_empty()
            && let Some(outer) = self.h3_registration(self.text(func), node)
        {
            route = super::registrar::route_of(outer, self.source);
        }
        if cypress && route.is_empty() {
            return;
        }
        // The shared helper, not a local re-scan: it also finds a
        // closure sitting in an options object, which is how Azure
        // Functions' v4 model writes every handler
        // (`app.http("name", { handler: async () => … })`). Scanning
        // argument position alone left that whole runtime enumerating
        // nothing.
        let closures = super::registrar::inline_closures(node);
        let call_route = route;
        for closure in closures {
            // A closure in a route object (`server.route({ path, handler:
            // () => … })`) is routed by the object's own path.
            let route = if call_route.is_empty() {
                super::registrar::enclosing_object_route(closure, node, self.source)
                    .unwrap_or_default()
            } else {
                call_route.clone()
            };
            if self.grammar.kind(closure) == "method_definition" {
                self.minted_methods.insert(closure.start_byte() as u32);
            }
            let line = (closure.start_position().row as u32) + 1;
            // A named function expression (`function List(req, res) {}`,
            // AngularJS's `['$http', function Ctrl($http) {}]`) is already
            // a definition under its own name (`extract_named_fn_args`,
            // `extract_named_fn_child`): the registration names it, and a
            // `handler_at_<line>` copy would only duplicate it.
            let own_name = matches!(
                self.grammar.kind(closure),
                "function_expression" | "function" | "generator_function"
            )
            .then(|| self.grammar.field(closure, "name"))
            .flatten()
            .map(|n| self.text(n).to_string())
            .filter(|n| !n.is_empty());
            // A handler under an options-object key is named by its key
            // path (`methods.tasks.insert`, `serve.fetch`): what the
            // framework calls it by, where a position name says nothing.
            // A key path minted already in this file (`route.handler` of
            // two `server.route({ handler })` calls) is told apart by its
            // line, so two registrations never share a node.
            let simple = own_name.clone().unwrap_or_else(|| {
                match super::registrar::options_key_path(
                    closure,
                    node,
                    self.source,
                    &context,
                ) {
                    Some(path) if self.minted_paths.insert(path.clone()) => path,
                    Some(path) => format!("{path}_at_{line}"),
                    None => format!("handler_at_{line}"),
                }
            });
            // The key path is the simple name too, as `handler_at_<line>`
            // was: a minted handler is reached through its registration,
            // never by a bare-name guess (`el.data('k')` is not a Vue
            // component's `data()`).
            let qn_name = simple.clone();
            if own_name.is_none() {
                let qn = self.qn(&qn_name);
                let (sl, el) = line_range(closure);
                self.facts.definitions.push(DefRecord {
                    simple_name: simple.clone(),
                    qualified_name: qn,
                    variant: DefVariant::NamedClosure,
                    start_line: sl,
                    end_line: el,
                    start_byte: closure.start_byte() as u32,
                    end_byte: closure.end_byte() as u32,
                    signature_hint: super::extract_signature(self.text(closure)),
                    visibility: String::new(),
                    attributes: vec!["synthetic".to_string()],
                    ..Default::default()
                });
            }
            self.facts.references.push(RefRecord {
                property_read: false,
                arg_labels: Vec::new(),
                arg_type: None,
                from_macro_arg: false,
                path_receiver: false,
                dot_call: false,
                arrow: false,
                macro_call: false,
                invocant: false,
                implicit_receiver: false,
                loose_self: false,
                not_def: None,
                arity: None,
                value_ref: false,
                constructs: false,
                paren_less: false,
                typed_receiver: false,
                weak_receiver_type: false,
                name: simple,
                receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                site_line: line,
                site_byte: closure.start_byte() as u32,
                context: context.clone(),
                route: route.clone(),
                kwargs: Vec::new(),
                retyped_receiver: false,
                receiver_module: None,
                name_arg: super::registrar::name_arg_of(node, self.source),
                slot: super::registrar::handler_slot(closure, node, self.source),
                kotlin: None,
            });
        }
    }
}

/// `(await import('./m')).api` as `require('./m').api`: the module is loaded
/// where it is used, and nothing names it.
fn awaited_module(receiver: &str) -> Option<String> {
    // `await (await import('./m')).go()` parses as a call of `await`.
    let receiver = receiver.strip_prefix("await ").unwrap_or(receiver);
    let inner = receiver.strip_prefix("(await import(")?;
    let quote = inner.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let (spec, rest) = inner[1..].split_once(quote)?;
    let rest = rest.strip_prefix("))")?;
    Some(format!("require({quote}{spec}{quote}){rest}"))
}

/// `ak.Producer`, the whole of a type written through one name.
fn qualified_type(raw: &str) -> Option<&str> {
    let ident = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
    };
    let (ns, ty) = raw.split_once('.')?;
    (ident(ns) && ident(ty)).then_some(raw)
}

/// The fields `bodies` (a class's, or its methods') assign a `new X()` and
/// nothing else but `null` or `undefined`, with the class as written and
/// where each assignment is.
pub(super) fn constructed_fields(
    bodies: Vec<Node>,
    source: &[u8],
) -> std::collections::BTreeMap<String, (String, Vec<u32>)> {
    let text = |n: Node| n.utf8_text(source).unwrap_or("");
    let mut fields: std::collections::BTreeMap<String, Option<(String, Vec<u32>)>> =
        std::collections::BTreeMap::new();
    let mut stack = bodies;
    while let Some(n) = stack.pop() {
        let mut c = n.walk();
        for k in n.named_children(&mut c) {
            // Their `this` is another object.
            if matches!(
                k.kind(),
                "class"
                    | "class_declaration"
                    | "abstract_class_declaration"
                    | "function_declaration"
                    | "function_expression"
                    | "object"
            ) {
                continue;
            }
            stack.push(k);
            if !matches!(
                k.kind(),
                "assignment_expression" | "augmented_assignment_expression"
            ) {
                continue;
            }
            let (Some(left), Some(right)) = (
                k.child_by_field_name("left"),
                k.child_by_field_name("right"),
            ) else {
                continue;
            };
            let (Some(obj), Some(prop)) = (
                left.child_by_field_name("object"),
                left.child_by_field_name("property"),
            ) else {
                continue;
            };
            if obj.kind() != "this"
                || matches!(right.kind(), "null" | "undefined")
                || text(right) == "undefined"
            {
                continue;
            }
            let ty = right
                .child_by_field_name("constructor")
                .filter(|f| {
                    right.kind() == "new_expression"
                        && k.kind() == "assignment_expression"
                        && (f.kind() == "identifier"
                            || qualified_type(text(*f)).is_some())
                })
                .map(|f| (text(f).to_string(), vec![f.start_byte() as u32]));
            fields
                .entry(text(prop).to_string())
                .and_modify(|have| match (have.as_mut(), &ty) {
                    (Some((had, sites)), Some((now, site))) if had == now => {
                        sites.extend(site)
                    }
                    _ => *have = None,
                })
                .or_insert(ty);
        }
    }
    fields
        .into_iter()
        .filter_map(|(f, t)| t.map(|t| (f, t)))
        .collect()
}

/// Fills [`cgg_core::JsFacts::stored_params`] and its kin.
pub(crate) fn note_stored(
    facts: &mut FileFacts,
    root: Node,
    source: &[u8],
    grammar: &crate::Grammar,
) {
    let (stored, handed) = super::js_fields::stored(root, source, grammar);
    if !stored.is_empty() || !handed.is_empty() {
        let js = facts.js.get_or_insert_default();
        (js.stored_params, js.handed) = (stored, handed);
    }
}

/// Keeps in [`FileFacts::built_fields`] the fields whose class is not the
/// name of a parameter, a local or a nested declaration where it is
/// constructed. For after [`FileFacts::ts_hiding`] is read.
pub(crate) fn settle_built_fields(
    facts: &mut FileFacts,
    built: Vec<(cgg_core::BuiltField, Vec<u32>)>,
) {
    if built.is_empty() {
        return;
    }
    let mut hidden: std::collections::HashMap<&str, Vec<(u32, u32)>> =
        std::collections::HashMap::new();
    for h in &facts.ts_hiding {
        let spans = hidden.entry(h.name.as_str()).or_default();
        spans.push((h.start_byte, h.end_byte));
    }
    let kept: Vec<cgg_core::BuiltField> = built
        .into_iter()
        .filter(|(f, sites)| {
            let head = f.class.split('.').next().unwrap_or(&f.class);
            !hidden.get(head).is_some_and(|spans| {
                spans
                    .iter()
                    .any(|(s, e)| sites.iter().any(|at| s <= at && at < e))
            })
        })
        .map(|(f, _)| f)
        .collect();
    facts.built_fields = kept;
}

/// Scope each `x = require('m')` assignment (`assigned`, indices into
/// `facts.imports`) to the binding it writes. An assignment writes the
/// innermost declaration of `x` around it: when that is a local of a
/// function (`let x; try { x = require('m') } catch {}`, or a
/// parameter), the import is that local's, in scope over its binding
/// span; when it is module-level or undeclared, the assignment writes
/// the module's (or the global) binding, and the import stays
/// file-wide. A minified file gets no scope evidence, as everywhere
/// (`crate::MINIFIED_LINE_BYTES`).
pub(crate) fn scope_assigned_requires(
    facts: &mut FileFacts,
    assigned: &[usize],
    tree: &Tree,
    source: &[u8],
) {
    if assigned.is_empty()
        || crate::longest_line_bytes(source) > crate::MINIFIED_LINE_BYTES
    {
        return;
    }
    let locals = crate::locals::collect(&facts.language, tree, source);
    for &i in assigned {
        let Some(imp) = facts.imports.get_mut(i) else {
            continue;
        };
        let site = imp.site_byte;
        imp.scope = locals
            .iter()
            .filter(|b| b.name == imp.alias && b.start_byte <= site && site < b.end_byte)
            .min_by_key(|b| (b.end_byte - b.start_byte, std::cmp::Reverse(b.start_byte)))
            .map(|b| (b.start_byte, b.end_byte));
    }
}

/// The function nodes a JS/TS `var` is scoped to.
const JS_FUNCTION_KINDS: &[&str] = &[
    "function_declaration",
    "function_expression",
    "function",
    "arrow_function",
    "method_definition",
    "generator_function_declaration",
    "generator_function",
    "class_static_block",
];

fn line_range(n: Node) -> (u32, u32) {
    (
        (n.start_position().row as u32) + 1,
        (n.end_position().row as u32) + 1,
    )
}

/// Visibility of a `method_definition`, read from the grammar.
///
/// Only a class member has one: TypeScript's `accessibility_modifier`
/// (`public`/`protected`/`private`), or an ECMAScript `#name`, which is
/// private at runtime as well. A class member with neither is public —
/// the language default in both TypeScript and JavaScript. A method in
/// an object literal has no visibility of its own (what the object is
/// exported or assigned as decides it), so it stays `Vis::Unknown`, as
/// does every free function: this plugin does not model module-level
/// visibility.
///
/// TypeScript's `private`/`protected` are compile-time only — bracket
/// access (`obj["m"]`) and `as any` reach them — which is one reason the
/// TypeScript plugin still does not declare the visibility signal, and
/// its dead-code findings stay capped below `High`.
fn class_member_vis(node: Node) -> cgg_core::Vis {
    if node.parent().map(|p| p.kind()) != Some("class_body") {
        return cgg_core::Vis::Unknown;
    }
    let modifier = node
        .children(&mut node.walk())
        .find(|c| c.kind() == "accessibility_modifier")
        .and_then(|m| m.child(0))
        .map(|t| t.kind());
    match modifier {
        Some("private") => cgg_core::Vis::Private,
        Some("protected") => cgg_core::Vis::Protected,
        Some("public") => cgg_core::Vis::Public,
        _ if node
            .child_by_field_name("name")
            .or_else(|| node.child_by_field_name("property"))
            .is_some_and(|n| n.kind() == "private_property_identifier") =>
        {
            cgg_core::Vis::Private
        }
        _ => cgg_core::Vis::Public,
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
        p.set_language(&tree_sitter_javascript::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        JavaScriptPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.js"),
            &tree,
            src.as_bytes(),
        )
    }

    fn imports_of(f: &FileFacts, kind: &str) -> Vec<(String, String)> {
        f.imports
            .iter()
            .filter(|i| i.kind == kind)
            .map(|i| (i.path.clone(), i.alias.clone()))
            .collect()
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    /// FINDINGS A4: what a module re-exports from another, so a call
    /// through a barrel file can be followed to the module defining it.
    /// The plain `import` record of the same statement stays.
    /// An array or string literal types its local as the builtin.
    #[test]
    fn array_and_string_literals_type_their_local() {
        let f = extract(
            "function f() {\n  const a = [];\n  const s = 'x';\n  const o = {};\n}\n",
        );
        let got: Vec<(&str, &str)> = f
            .local_types
            .iter()
            .map(|t| (t.var_name.as_str(), t.type_name.as_str()))
            .collect();
        assert_eq!(got, vec![("a", "Array"), ("s", "String")]);
    }

    #[test]
    fn es_reexports_are_recorded() {
        let f = extract(
            "export * from './impl';\n\
             export * as u from './util';\n\
             export { a, b as c, default as D } from './re';\n",
        );
        assert_eq!(
            imports_of(&f, "re-export"),
            pairs(&[
                ("./impl", "*"),
                ("./util", "* as u"),
                ("./re", "a, b as c, default as D"),
            ])
        );
        assert_eq!(imports_of(&f, "import").len(), 3);
    }

    /// A default export cgg cannot name is recorded as unknown, so the
    /// resolver does not take a miss through it as proof of absence.
    #[test]
    fn unreadable_default_exports_are_marked_unknown() {
        let f = extract(
            "function make() { return {}; }\n\
             export default make();\n\
             module.exports = make();\n\
             module.exports = { ...require('./a'), ...other, b };\n",
        );
        let locals: Vec<String> = imports_of(&f, "local-export")
            .into_iter()
            .map(|(_, a)| a)
            .collect();
        assert_eq!(
            locals,
            vec![
                "<value> as default".to_string(),
                "<value> as default".to_string(),
                "<value> as default, b".to_string(),
            ]
        );
        // A spread `require()` re-exports that module's names.
        assert_eq!(
            imports_of(&f, "re-export"),
            vec![("./a".to_string(), "*".to_string())]
        );
    }

    /// FINDINGS A4: names a module exports under another name or as its
    /// default, ES and CommonJS alike.
    #[test]
    fn local_exports_and_commonjs_exports_are_recorded() {
        let f = extract(
            "function run() {}\nfunction impl2() {}\n\
             export { run as go };\n\
             export default function main() {}\n\
             module.exports = { run, other: impl2, sub: require('./sub') };\n\
             exports.k = impl2;\n\
             module.exports = require('./proxy');\n\
             module.exports = function () {};\n\
             module.exports = new Store(cfg);\n",
        );
        assert_eq!(
            imports_of(&f, "local-export"),
            pairs(&[
                ("", "run as go"),
                ("", "main as default"),
                ("", "run, impl2 as other"),
                ("", "impl2 as k"),
                ("", "exports as default"),
                ("", "Store as default"),
            ])
        );
        assert_eq!(
            imports_of(&f, "re-export"),
            pairs(&[("./sub", "* as sub"), ("./proxy", "*, default")])
        );
    }

    #[test]
    fn function_declarations() {
        let src = "function greet(name) {}\nasync function fetchData() {}\n";
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert!(names.contains(&"greet"), "got: {names:?}");
        assert!(names.contains(&"fetchData"), "got: {names:?}");
    }

    #[test]
    fn arrow_function_named() {
        let src =
            "const add = (a, b) => a + b;\nlet mul = function(a, b) { return a*b; };\n";
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert!(names.contains(&"add"), "got: {names:?}");
        assert!(names.contains(&"mul"), "got: {names:?}");
    }

    #[test]
    fn class_methods() {
        let src = r#"
class Service {
    constructor(name) {}
    run() {}
    static create() {}
    get label() { return ""; }
}
"#;
        let f = extract(src);
        let by: std::collections::HashMap<_, _> = f
            .definitions
            .iter()
            .map(|d| (d.simple_name.clone(), d.variant))
            .collect();
        assert_eq!(by["constructor"], DefVariant::Constructor);
        assert_eq!(by["run"], DefVariant::InherentMethod);
        assert_eq!(by["create"], DefVariant::StaticMethod);
        assert_eq!(by["label"], DefVariant::Property);
        // Qualified names include class.
        assert!(
            f.definitions
                .iter()
                .any(|d| d.qualified_name == "Service.run")
        );
    }

    #[test]
    fn class_member_visibility_follows_private_names() {
        // The walker is shared with TypeScript; JavaScript's only access
        // syntax is the ECMAScript `#name`, and a class member without
        // one is public. Object-literal methods and functions stay
        // unknown.
        use cgg_core::Vis;
        let src = "class S {\n  #hidden() {}\n  shown() {}\n}\nconst o = { m() {} };\nfunction g() {}\n";
        let f = extract(src);
        let vis = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == n)
                .unwrap()
                .vis
        };
        assert_eq!(vis("#hidden"), Vis::Private);
        assert_eq!(vis("shown"), Vis::Public);
        assert_eq!(vis("m"), Vis::Unknown);
        assert_eq!(vis("g"), Vis::Unknown);
    }

    #[test]
    fn esm_imports_captured() {
        let src = "import { helper, scale as s } from './utils.js';\nimport * as math from './math.js';\n";
        let f = extract(src);
        assert!(
            f.imports
                .iter()
                .any(|i| i.kind == "from-import" && i.path == "./utils.js")
        );
        assert!(
            f.imports.iter().any(|i| i.kind == "import"
                && i.path == "./math.js"
                && i.alias == "math")
        );
    }

    #[test]
    fn call_expressions_captured() {
        let src = "function f() { greet('x'); obj.run(); }\n";
        let f = extract(src);
        let refs: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert!(refs.contains(&("greet", "")), "got: {refs:?}");
        assert!(refs.contains(&("run", "obj")), "got: {refs:?}");
    }

    #[test]
    fn export_from_and_assigned_require_are_imports() {
        let f = extract(
            "export * as oak from 'https://deno.land/x/oak@v12.1.0/mod.ts';\nvar sails;\ntry { sails = require('sails'); } catch (e) {}\n",
        );
        let paths: Vec<_> = f.imports.iter().map(|i| i.path.as_str()).collect();
        assert!(
            paths.contains(&"https://deno.land/x/oak@v12.1.0/mod.ts"),
            "{paths:?}"
        );
        assert!(paths.contains(&"sails"), "{paths:?}");
    }

    #[test]
    fn super_call_is_the_base_constructor() {
        let f = extract("class K extends P { constructor() { super(1); super.m(); } }");
        let refs: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert!(refs.contains(&("constructor", "super")), "{refs:?}");
        assert!(refs.contains(&("m", "super")), "{refs:?}");
    }

    // WS22 gap 8: a class field holding a function is a method of the
    // class; a field holding data is not. A function of a module-level object
    // literal goes by the object's name.
    #[test]
    fn class_field_functions_are_methods() {
        let f = extract(
            "class P {\n  state = {};\n  onClick = () => { this.go(); };\n  static make = function () {};\n  #hid = async () => {};\n  go() {}\n}\nconst o = { h: () => 1 };\n",
        );
        let got: Vec<(&str, DefVariant, cgg_core::Vis)> = f
            .definitions
            .iter()
            .map(|d| (d.qualified_name.as_str(), d.variant, d.vis))
            .collect();
        assert!(
            got.contains(&(
                "P.onClick",
                DefVariant::InherentMethod,
                cgg_core::Vis::Public
            )),
            "{got:?}"
        );
        assert!(
            got.contains(&("P.make", DefVariant::StaticMethod, cgg_core::Vis::Public)),
            "{got:?}"
        );
        assert!(
            got.contains(&("P.#hid", DefVariant::InherentMethod, cgg_core::Vis::Private)),
            "{got:?}"
        );
        assert!(
            !got.iter().any(|g| g.0 == "P.state" || g.0 == "h"),
            "{got:?}"
        );
        assert!(got.iter().any(|g| g.0 == "o.h"), "{got:?}");
    }

    fn extract_test_file(src: &str, test_file: bool) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_javascript::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        JavaScriptPlugin.extract(
            &crate::ExtractCtx::plain()
                .for_language("javascript")
                .for_test_file(test_file),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.test.js"),
            &tree,
            src.as_bytes(),
        )
    }

    /// WS24: a test file's `describe`/`it` callbacks are callables the
    /// harness rule enters; the same calls outside test code mint nothing.
    #[test]
    fn test_block_callbacks_are_handlers_only_in_test_files() {
        let src = "describe('lib', () => {\n  it('works', () => { helper(); });\n  test('named', namedCase);\n});\nre.test(s);\n";
        let handlers = |f: &FileFacts| -> Vec<String> {
            f.definitions
                .iter()
                .filter(|d| d.simple_name.starts_with("handler_at_"))
                .map(|d| d.simple_name.clone())
                .collect()
        };
        let f = extract_test_file(src, true);
        assert_eq!(handlers(&f), vec!["handler_at_1", "handler_at_2"]);
        let named: Vec<&str> = f
            .references
            .iter()
            .filter(|r| r.receiver_hint == cgg_core::VALUE_REF_HINT)
            .map(|r| r.name.as_str())
            .collect();
        assert!(named.contains(&"namedCase"), "{named:?}");
        // `re.test(s)` hands no callable over.
        assert!(!named.contains(&"s"), "{named:?}");

        let f = extract_test_file(src, false);
        assert!(handlers(&f).is_empty());
    }

    fn extract_with_refs(src: &str, refs: bool) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_javascript::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        JavaScriptPlugin.extract(
            &crate::ExtractCtx::plain()
                .for_language("javascript")
                .with_reference_sites(refs),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.js"),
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

    /// WS26 (gap 25): a function named as a value — passed, stored,
    /// returned or exported — is a reference site, recorded only when the
    /// run asks for reference sites.
    #[test]
    fn function_values_are_reference_sites() {
        let src = "import * as util from './u.js';\n\
                   class W { start(e) { xs.forEach(this.onTick); } }\n\
                   function make() { return made; }\n\
                   const arrow = () => arrowed;\n\
                   function main(o) {\n\
                     xs.map(mapper);\n\
                     setTimeout(tick, 10);\n\
                     xs.map(util.fmt);\n\
                     const t = { a: inTable, shorthand };\n\
                     o.cb = stored;\n\
                     const pick = o.f || fallback;\n\
                     const list = [inArray];\n\
                     return c ? yes : no;\n\
                   }\n\
                   module.exports = { exported };\n\
                   class B { constructor() { this.onB = this.onB.bind(this); } onB() {} }\n\
                   setTimeout(boundFree.bind(null, 1));\n\
                   export default byDefault;\n";
        let got = value_refs(&extract_with_refs(src, true));
        let want = [
            ("this", "onTick"),
            ("", "made"),
            ("", "arrowed"),
            ("", "mapper"),
            ("", "tick"),
            ("util", "fmt"),
            ("", "inTable"),
            ("", "shorthand"),
            ("", "stored"),
            ("", "fallback"),
            ("", "inArray"),
            ("", "yes"),
            ("", "no"),
            ("", "exported"),
            ("", "byDefault"),
            ("this", "onB"),
            ("", "boundFree"),
        ];
        for (recv, name) in want {
            assert!(
                got.contains(&(recv.to_string(), name.to_string())),
                "missing {recv}.{name} in {got:?}"
            );
        }
        // An ordinary run records none of them.
        assert!(value_refs(&extract_with_refs(src, false)).is_empty());
    }

    /// The near misses: a string naming a function, an object key spelled
    /// like one, a member read through a plain variable, and the
    /// condition of a ternary are data, not references.
    #[test]
    fn strings_keys_and_plain_member_reads_are_not_reference_sites() {
        let src = "function main(o) {\n\
                     log('inString');\n\
                     const t = { asKey: 1 };\n\
                     use(o.prop);\n\
                     const v = cond ? 1 : 2;\n\
                     use(this.notBound.call(this));\n\
                   }\n";
        let got = value_refs(&extract_with_refs(src, true));
        let names: Vec<&str> = got.iter().map(|(_, n)| n.as_str()).collect();
        for n in ["inString", "asKey", "prop", "cond", "notBound"] {
            assert!(!names.contains(&n), "{n} recorded: {got:?}");
        }
    }

    /// A minified file gets no parameter/local scope evidence, so its
    /// value positions are not recorded either.
    #[test]
    fn minified_files_record_no_reference_sites() {
        let pad = "x".repeat(crate::MINIFIED_LINE_BYTES);
        let src = format!("function main(e) {{ xs.map(mapper); }} var s = '{pad}';\n");
        assert!(value_refs(&extract_with_refs(&src, true)).is_empty());
    }
}
