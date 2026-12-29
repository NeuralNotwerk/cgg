//! Python plugin.
//!
//! Two-phase AST pass over a `tree-sitter-python` tree:
//!
//! * **Definitions** — `function_definition` (including async),
//!   `class_definition` methods, decorators treated as attribute
//!   annotations, and named lambdas bound via `assignment`
//!   (`foo = lambda x: x+1`).
//! * **References** — every `call` whose function is an identifier or
//!   an `attribute`.
//! * **Imports** — `import_statement` and `import_from_statement`,
//!   flattened with alias support.
//! * **Instance-field types** — `self.x = Foo(...)` and class
//!   annotations (`x: Foo`) become `self.x` LocalTypes on every method
//!   of that class, so the type propagator can rewrite `self.x.m()`.
//!
//! Module name for qualified names is derived from the file stem for
//! Task 4. Task 6 will refine this to the full dotted package path by
//! consulting `__init__.py` chains via stack-graphs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use cgg_core::{
    CallAssign, DefRecord, DefVariant, FieldType, FileFacts, FunctionReturn,
    ImportRecord, LocalType, MemberAlias, RefRecord, ids::FileId,
};
use tree_sitter::{Node, Tree};

use crate::LanguagePlugin;

#[derive(Debug)]
pub struct PythonPlugin;

impl LanguagePlugin for PythonPlugin {
    fn id(&self) -> &'static str {
        "python"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".py", ".pyi", ".ipynb"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &["python3", "python", "python2", "vpython3", "vpython"]
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            attributes: true,
            dyn_uses: true,
            exports: true,
            impls: true,
            test_defs: true,
            unreachable: true,
            value_refs: true,
            visibility: true,
            ..Default::default()
        }
    }

    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_python::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "python");
        let module = module_name(path, ctx.tree_files());
        // The dotted name other modules import this file by: the module
        // name, which for a package's `__init__.py` is the package
        // itself (its definitions still carry `pkg.__init__.` in their
        // qualified names). The resolver maps an import onto the file
        // through this, rather than matching names across the tree.
        let importable = module
            .strip_suffix(".__init__")
            .unwrap_or(if module == "__init__" { "" } else { &module });
        if !importable.is_empty() {
            facts.packages = vec![importable.to_string()];
        }
        let mut walker = Walker {
            ctx: *ctx,
            source,
            facts: &mut facts,
            scope: vec![module],
            scope_is_class: vec![false],
            bases: Vec::new(),
            class_field_types: Vec::new(),
            class_field_annotated: Vec::new(),
            class_field_rebound: Vec::new(),
            class_callable_fields: Vec::new(),
            function_local_classes: BTreeSet::new(),
            registrar_aliases: std::collections::HashMap::new(),
            bound_names: BTreeSet::new(),
            globals: BTreeSet::new(),
            py: cgg_core::PyFacts::default(),
            assigns_members: false,
            bindings: None,
        };
        walker.walk(tree.root_node());
        let local_classes = std::mem::take(&mut walker.function_local_classes);
        let bound_names = std::mem::take(&mut walker.bound_names);
        let globals = std::mem::take(&mut walker.globals);
        let py = std::mem::take(&mut walker.py);
        let assigns_members = walker.assigns_members;
        let mut out = facts;
        apply_curried_decorators(&mut out, tree.root_node(), source, ctx.tree_files());
        // A module binding bound again anywhere (a second module-level
        // assignment, a `for` target, a function's `global`) names no one
        // instance for an importer.
        if !out.module_types.is_empty() {
            let mut counts: BTreeMap<String, u32> = BTreeMap::new();
            let mut globals: BTreeSet<String> = BTreeSet::new();
            module_rebinds(tree.root_node(), source, &mut counts, &mut globals);
            out.module_types.retain(|m| {
                counts.get(&m.var_name).copied().unwrap_or(0) <= 1
                    && !globals.contains(&m.var_name)
            });
        }
        // A class defined inside a function whose name is defined more
        // than once in the file names no single type: two tests that each
        // define a local `_CrawlSpider` share an owner name, so typing
        // `spider = _CrawlSpider()` bound one test's call to the other
        // test's class. Those receivers stay untyped, as before. A
        // function-local class with a unique name is typed normally.
        if !local_classes.is_empty() {
            let mut seen: BTreeMap<&str, u32> = BTreeMap::new();
            for c in &out.classes {
                let n = c.class_qn.rsplit('.').next().unwrap_or(&c.class_qn);
                *seen.entry(n).or_default() += 1;
            }
            let ambiguous: BTreeSet<String> = local_classes
                .into_iter()
                .filter(|n| seen.get(n.as_str()).copied().unwrap_or(0) > 1)
                .collect();
            if !ambiguous.is_empty() {
                out.local_types
                    .retain(|t| !ambiguous.contains(&t.type_name));
            }
        }
        if ctx.deadcode_signals {
            out.unreachable =
                super::cfg::unreachable_after_terminator(tree, &super::cfg::PYTHON);
        }
        if ctx.deadcode_signals {
            out.dyn_uses = super::dynuse::extract(tree, source, "python");
        }
        // `__all__` is Python's explicit export list; a name in it is
        // public API even when nothing in the package references it.
        out.exports = py_dunder_all(tree, source);
        let mut py = cgg_core::PyFacts {
            globals: globals.into_iter().collect(),
            unbound_calls: if binds_only_what_it_shows(ctx, path, tree, source) {
                unbound_calls(&out, &bound_names)
            } else {
                Vec::new()
            },
            ..py
        };
        retain_scoped_value_refs(&mut out);
        type_keyed_handlers(&mut out, tree.root_node(), source);
        crate::keyed_objects::record(
            &mut out,
            tree.root_node(),
            source,
            &|v| {
                (v.kind() == "call")
                    .then(|| constructor_type(v.child_by_field_name("function")?, source))
                    .flatten()
            },
            assigns_members,
        );
        keep_nameable(&mut py, &out);
        if py != cgg_core::PyFacts::default() {
            out.py = Some(Box::new(py));
        }
        out
    }
}

/// A bound method handed to a registrar through a dict entry
/// (`add_node("plan", steps["plan"].run)`) is the method of the class
/// the file constructs under that key (`{"plan": Planner(…)}`,
/// `dict(plan=Planner(…))`): the receiver is
/// typed at the handler's own site, as a scoped type named by the
/// receiver text, which the registrar matcher reads the way it reads a
/// typed local's (`frameworks::local_type_at`). Only a key the file
/// builds with one class everywhere it writes it; a key also holding
/// anything else, or another class, types nothing.
fn type_keyed_handlers(facts: &mut FileFacts, root: Node, source: &[u8]) {
    let wanted: Vec<(usize, String)> = facts
        .references
        .iter()
        .enumerate()
        .filter(|(_, r)| r.receiver_hint == cgg_core::VALUE_REF_HINT)
        .filter_map(|(i, r)| Some((i, subscript_key(r.receiver_module.as_deref()?)?)))
        .collect();
    if wanted.is_empty() {
        return;
    }
    // key -> the one class constructed under it (`None`: several, or a
    // value that is no construction).
    let mut keyed: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut note = |key: String, ty: Option<String>| {
        keyed
            .entry(key)
            .and_modify(|t| {
                if *t != ty {
                    *t = None;
                }
            })
            .or_insert(ty);
    };
    let constructed = |v: Node| -> Option<String> {
        if v.kind() != "call" {
            return None;
        }
        constructor_type(v.child_by_field_name("function")?, source)
    };
    // A file defining its own `dict` builds nothing through `dict(…)`.
    let builtin_dict = !facts.definitions.iter().any(|d| d.simple_name == "dict");
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "dictionary" => {
                let mut c = n.walk();
                for pair in n.named_children(&mut c).filter(|p| p.kind() == "pair") {
                    let (Some(k), Some(v)) = (
                        pair.child_by_field_name("key"),
                        pair.child_by_field_name("value"),
                    ) else {
                        continue;
                    };
                    if let Some(key) = plain_string(k, source) {
                        note(key, constructed(v));
                    }
                }
            }
            "call"
                if builtin_dict
                    && n.child_by_field_name("function").is_some_and(|f| {
                        f.kind() == "identifier"
                            && f.utf8_text(source).ok() == Some("dict")
                    }) =>
            {
                if let Some(args) = n.child_by_field_name("arguments") {
                    let mut c = args.walk();
                    for kw in args
                        .named_children(&mut c)
                        .filter(|a| a.kind() == "keyword_argument")
                    {
                        let (Some(k), Some(v)) = (
                            kw.child_by_field_name("name"),
                            kw.child_by_field_name("value"),
                        ) else {
                            continue;
                        };
                        if let Ok(key) = k.utf8_text(source) {
                            note(key.to_string(), constructed(v));
                        }
                    }
                }
            }
            _ => {}
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    for (i, key) in wanted {
        let Some(Some(ty)) = keyed.get(&key) else {
            continue;
        };
        let r = &facts.references[i];
        let Some(q) = r.receiver_module.clone() else {
            continue;
        };
        facts.scoped_types.push(cgg_core::ScopedType {
            name: q,
            type_name: ty.clone(),
            start_byte: r.site_byte,
            end_byte: r.site_byte + 1,
        });
    }
}

/// The key of a receiver written as a string-keyed subscript:
/// `steps["plan"]`, `self.steps['plan']` → `plan`.
fn subscript_key(receiver: &str) -> Option<String> {
    let inner = receiver.strip_suffix(']')?;
    let open = inner.rfind('[')?;
    if open == 0 {
        return None;
    }
    let lit = inner[open + 1..].trim();
    let quote = lit.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let key = lit.strip_prefix(quote)?.strip_suffix(quote)?;
    (!key.is_empty() && !key.contains(['"', '\'', '\\', '{', '}']))
        .then(|| key.to_string())
}

/// The text of a plain string literal (`"plan"`, `'plan'`): no
/// prefix, interpolation or concatenation.
pub(crate) fn plain_string(n: Node, source: &[u8]) -> Option<String> {
    if n.kind() != "string" {
        return None;
    }
    let t = n.utf8_text(source).ok()?;
    let quote = t.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let key = t.strip_prefix(quote)?.strip_suffix(quote)?;
    (!key.is_empty() && !key.contains(['"', '\'', '\\', '{', '}']))
        .then(|| key.to_string())
}

/// Derive a module name from the file path.
///
/// Walks the path's parents looking for directories that `tree_files`
/// knows to contain `__init__.py`; those become module name segments, giving the full
/// dotted path (`pkg.sub.module`). If no package markers are found,
/// falls back to the file stem.
fn module_name(path: &Path, tree_files: Option<&crate::TreeFiles>) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("module");
    let mut parts: Vec<String> = vec![stem.to_string()];
    // Absolute, so the packages above a root given as `.` count as they
    // do under every other spelling of it.
    let path = &*super::manifest::absolute(path);
    let mut dir = path.parent();
    while let Some(d) = dir {
        if tree_files.is_some_and(|t| t.is_python_package(d))
            && let Some(name) = d.file_name().and_then(|s| s.to_str())
        {
            parts.push(name.to_string());
            dir = d.parent();
            continue;
        }
        break;
    }
    parts.reverse();
    parts.join(".")
}

struct Walker<'a> {
    /// The names the function last asked about binds, and how often:
    /// see [`python_bindings`].
    bindings: Option<(usize, std::collections::HashMap<&'a str, usize>)>,
    /// File-level aliases of a registrar (`tool = mcp.tool`), read at the
    /// module node: see `registrar::file_aliases`.
    registrar_aliases: std::collections::HashMap<String, String>,
    source: &'a [u8],
    /// Per-run extraction switches; see `crate::ExtractCtx`.
    ctx: crate::ExtractCtx<'a>,
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// Parallel to `scope`: whether each entry is a `class` body. A
    /// `def` is a method only when its *immediate* scope is a class; a
    /// function nested inside a method is a plain function.
    scope_is_class: Vec<bool>,
    /// Base classes of the enclosing `class`, innermost last.
    bases: Vec<Vec<String>>,
    /// Instance-attribute types of the enclosing `class`, innermost last.
    /// `self.controller = Controller(...)` and `controller: Controller`
    /// both land here; a post-pass on the class copies them onto every
    /// method as `self.<field>` LocalTypes so the type propagator can
    /// rewrite `self.controller.open()`.
    class_field_types: Vec<BTreeMap<String, String>>,
    /// Fields of the enclosing `class` whose type came from a class-level
    /// annotation. The declared type wins over any assignment.
    class_field_annotated: Vec<BTreeSet<String>>,
    /// Fields of the enclosing `class` some `self.<field> = …` assigns a
    /// value that is neither a construction nor a builtin container (nor
    /// `None`): a container type recorded for such a field is dropped at
    /// class exit, since the field may hold something else.
    class_field_rebound: Vec<BTreeSet<String>>,
    /// Fields of the enclosing `class` bound to a function value: a
    /// class-level `f = helper` (`("", "helper")`) or `self.check =
    /// self._check` (`("self", "_check")`). `None` when two bindings
    /// disagree. Emitted at class exit as `self.<field>` member aliases.
    class_callable_fields: Vec<BTreeMap<String, Option<(String, String)>>>,
    /// Names of classes defined inside a function body anywhere in the
    /// file. Their names are not unique across the file, so they are
    /// never used as a receiver type.
    function_local_classes: BTreeSet<String>,
    /// Every name some assignment, parameter, loop, `with`, `except`,
    /// pattern or `global` of the file binds, in whatever scope.
    bound_names: BTreeSet<String>,
    /// Names a `global` statement declares.
    globals: BTreeSet<String>,
    /// Dict entries read, parameters stored and functions handed over.
    py: cgg_core::PyFacts,
    /// Some `Api.load = f` writes an attribute of another object.
    assigns_members: bool,
}

impl<'a> Walker<'a> {
    fn text(&self, node: Node) -> &str {
        node.utf8_text(self.source).unwrap_or("")
    }

    fn walk(&mut self, node: Node) {
        let kind = node.kind();
        if kind == "module" && node.parent().is_none() {
            self.registrar_aliases =
                super::registrar::file_aliases(&self.ctx, node, self.source);
        }
        if self.ctx.reference_sites {
            self.capture_value_positions(node);
        }
        if self.ctx.property_sites {
            self.capture_property_reads(node);
        }
        self.note_bound_names(node, kind);
        if matches!(kind, "for_statement" | "for_in_clause") {
            self.note_entry_loop(node);
        }
        match kind {
            "class_definition" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                // Checked before the push: is any enclosing scope a function?
                if !name.is_empty() && self.scope_is_class.iter().skip(1).any(|c| !c) {
                    self.function_local_classes.insert(name.clone());
                }
                if !name.is_empty() {
                    self.scope.push(name);
                    self.scope_is_class.push(true);
                }
                // `class Encoder(nn.Module)` is the only thing that says
                // the runtime calls `forward`; nothing else in the file
                // does.
                let mut bases = super::attrs::base_types(node, self.source);
                bases.extend(computed_bases(node, self.source));
                // Recorded for every class, methods or not, so an
                // inheritance chain can pass through
                // `class Middle(Base): pass`.
                self.facts.classes.push(cgg_core::ClassDecl {
                    class_qn: self.scope.join("."),
                    base_types: bases.clone(),
                    line: node.start_position().row as u32 + 1,
                });
                self.bases.push(bases);
                collect_class_fields(node, self.source, &self.scope, self.facts);
                self.class_field_types.push(BTreeMap::new());
                if let Some(fields) = self.class_field_types.last_mut() {
                    scan_class_annotations(node, self.source, fields);
                }
                self.class_field_annotated.push(
                    self.class_field_types
                        .last()
                        .map(|m| m.keys().cloned().collect())
                        .unwrap_or_default(),
                );
                self.class_field_rebound.push(BTreeSet::new());
                self.class_callable_fields.push(BTreeMap::new());
                self.scan_class_callable_fields(node);
                self.walk_children(node);
                self.drop_rebound_container_fields();
                self.emit_instance_field_types();
                self.emit_parameter_field_types(node);
                self.emit_callable_field_aliases();
                self.class_callable_fields.pop();
                self.class_field_types.pop();
                self.class_field_annotated.pop();
                self.class_field_rebound.pop();
                self.bases.pop();
                if node.child_by_field_name("name").is_some() {
                    self.scope.pop();
                    self.scope_is_class.pop();
                }
                return;
            }
            "function_definition" => {
                self.record_function(node);
                // Push the function name to enable nested-function qualified names.
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if !name.is_empty() {
                    self.scope.push(name.clone());
                    self.scope_is_class.push(false);
                }
                self.walk_children(node);
                if !name.is_empty() {
                    self.scope.pop();
                    self.scope_is_class.pop();
                }
                return;
            }
            "expression_statement" => {
                // Named lambdas: `foo = lambda x: x + 1`
                if let Some(rec) = self.named_lambda(node) {
                    self.facts.definitions.push(rec);
                }
                // Constructor inference: `x = Foo(...)`
                self.infer_assignment_type(node);
                self.capture_assignment_refs(node);
                self.walk_children(node);
                return;
            }
            "import_statement" | "import_from_statement" => {
                self.record_import(node);
                return;
            }
            "call" => {
                let context = match self.ref_from_call(node) {
                    Some(r) => {
                        // Django's `urls.py` is ordinary Python:
                        // `path("users/", views.list_users)` puts the
                        // handler in argument position, so the callee
                        // alone says nothing.
                        let context = if r.receiver_hint.is_empty() {
                            r.name.clone()
                        } else {
                            format!("{}.{}", r.receiver_hint, r.name)
                        };
                        self.facts.references.push(r);
                        let context = self
                            .registrar_aliases
                            .get(&context)
                            .cloned()
                            .or_else(|| {
                                self.ctx
                                    .wrapper_registrar(&context, node.start_byte() as u32)
                                    .map(str::to_string)
                            })
                            .unwrap_or(context);
                        let extra = super::registrar::capture(
                            &self.ctx,
                            node,
                            self.source,
                            &context,
                        );
                        extra.into_facts(self.facts);
                        context
                    }
                    // The callee is not a plain name —
                    // `ConfigAttribute[timedelta](...)` is a subscript,
                    // and a call on any other expression lands here too.
                    // Nothing names the *callee* (what a dict holds is
                    // read by the resolver), but the arguments are
                    // still references, and flask's two `_make_timedelta`
                    // definitions were reported dead on exactly this
                    // shape. An empty context matches no registrar verb,
                    // which is the right answer for an unnameable callee.
                    None => {
                        self.note_entry_call(node);
                        String::new()
                    }
                };
                self.note_handed(node);
                // A callable handed to an *ordinary* call — click's
                // `callback=`, SQLAlchemy's `event.listen`,
                // `staticmethod(...)` — is a real reference that no
                // framework rule covers. Without it the target reads as
                // never-referenced.
                let vals = super::registrar::capture_value_refs(
                    &self.ctx,
                    node,
                    self.source,
                    &context,
                );
                self.facts.references.extend(vals);
                self.walk_children(node);
                return;
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// `HOOKS[name](x)`, `HOOKS.get(name)(x)`, `{"load": f}["load"]()`.
    fn note_entry_call(&mut self, call: Node) {
        let Some(func) = call.child_by_field_name("function") else {
            return;
        };
        if let Some(entry) = entry_text(func, self.source) {
            self.py.entry_calls.push((
                call.start_byte() as u32,
                call.start_position().row as u32 + 1,
                entry,
            ));
        }
    }

    /// `for a in AGENTS.values()` and `for k, a in AGENTS.items()`, in a
    /// loop or a comprehension.
    fn note_entry_loop(&mut self, node: Node) {
        let (Some(left), Some(mut right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        let after = right.end_byte() as u32;
        // `list(AGENTS.values())` holds the same objects.
        while right.kind() == "call"
            && right.child_by_field_name("function").is_some_and(|f| {
                matches!(self.text(f), "list" | "tuple" | "sorted" | "reversed")
            })
            && let Some(inner) = right
                .child_by_field_name("arguments")
                .and_then(|a| a.named_child(0))
        {
            right = inner;
        }
        let Some(f) = right
            .child_by_field_name("function")
            .filter(|f| right.kind() == "call" && f.kind() == "attribute")
        else {
            return;
        };
        let (Some(dict), Some(method)) = (
            f.child_by_field_name("object"),
            f.child_by_field_name("attribute"),
        ) else {
            return;
        };
        let target = match (self.text(method), left.kind()) {
            ("values", "identifier") => Some(left),
            ("items", "pattern_list" | "tuple_pattern") => left.named_child(1),
            _ => None,
        };
        let Some(target) = target.filter(|t| t.kind() == "identifier") else {
            return;
        };
        if !is_dotted(dict) {
            return;
        }
        // A comprehension's variables hold all over it, a loop's from the
        // value on.
        let (start, end) = match node.parent() {
            Some(p) if node.kind() == "for_in_clause" => (p.start_byte(), p.end_byte()),
            _ => (after as usize, node.end_byte()),
        };
        self.py.entry_names.push(cgg_core::EntryName {
            name: self.text(target).to_string(),
            entry: format!("{}[_]", self.text(dict)),
            start_byte: start as u32,
            end_byte: end as u32,
        });
    }

    /// `agent = AGENTS[name]`, `agent = AGENTS.get(name)`.
    fn note_entry_local(&mut self, assign: Node, left: Node, right: Node) {
        if left.kind() != "identifier" {
            return;
        }
        if let Some(entry) = entry_text(right, self.source) {
            self.py.entry_names.push(cgg_core::EntryName {
                name: self.text(left).to_string(),
                entry,
                start_byte: assign.end_byte() as u32,
                end_byte: assign.end_byte() as u32,
            });
        }
    }

    /// `self.check = check` where `check` is a parameter of the method
    /// around it.
    fn note_param_field(&mut self, left: Node, field: &str, param: &str) {
        if self.scope_is_class.last() != Some(&false)
            || self.scope_is_class.iter().rev().nth(1) != Some(&true)
        {
            return;
        }
        let Some(params) = std::iter::successors(left.parent(), |n| n.parent())
            .find(|n| n.kind() == "function_definition")
            .and_then(|f| f.child_by_field_name("parameters"))
        else {
            return;
        };
        let mut c = params.walk();
        let mut index = 0u32;
        let mut by_place = true;
        for p in params.named_children(&mut c) {
            let name = p
                .child_by_field_name("name")
                .or_else(|| (p.kind() == "identifier").then_some(p))
                .or_else(|| p.named_child(0));
            match p.kind() {
                "keyword_separator" | "list_splat_pattern" => {
                    by_place = false;
                    continue;
                }
                "identifier"
                | "typed_parameter"
                | "default_parameter"
                | "typed_default_parameter" => {}
                _ => continue,
            }
            // `*args: T`, `**kw: T`.
            if name.is_some_and(|n| n.kind() != "identifier") {
                by_place = false;
                continue;
            }
            if name.is_some_and(|n| self.text(n) == param) {
                // `self` is the first.
                let Some(place) = index.checked_sub(1) else {
                    return;
                };
                let default = p
                    .child_by_field_name("value")
                    .filter(|v| v.kind() == "identifier")
                    .map(|v| self.text(v).to_string())
                    .unwrap_or_default();
                self.py.param_fields.push(cgg_core::ParamField {
                    class_qn: self.scope[..self.scope.len() - 1].join("."),
                    method: self.scope.last().cloned().unwrap_or_default(),
                    field: field.to_string(),
                    param: param.to_string(),
                    index: by_place.then_some(place),
                    default,
                });
                return;
            }
            index += 1;
        }
    }

    /// The names and members in the arguments of `Runner(do_check,
    /// other=self.on_other)`.
    fn note_handed(&mut self, call: Node) {
        let (Some(func), Some(args)) = (
            call.child_by_field_name("function"),
            call.child_by_field_name("arguments"),
        ) else {
            return;
        };
        let builds = is_dotted(func) && constructor_type(func, self.source).is_some();
        let method = match func.child_by_field_name("attribute") {
            Some(m) if !builds => self.text(m).to_string(),
            _ if builds => String::new(),
            _ => return,
        };
        let mut c = args.walk();
        // Nothing here names a function.
        if !args.named_children(&mut c).any(|a| match a.kind() {
            "keyword_argument" => a.child_by_field_name("value").is_some_and(is_dotted),
            _ => is_dotted(a),
        }) {
            return;
        }
        let owner = self
            .scope_is_class
            .iter()
            .rposition(|c| *c)
            .map(|i| self.scope[..=i].join("."))
            .unwrap_or_default();
        let mut c = args.walk();
        for (i, a) in args
            .named_children(&mut c)
            .filter(|a| a.kind() != "comment")
            .enumerate()
        {
            let (keyword, value) = match a.kind() {
                "keyword_argument" => (
                    a.child_by_field_name("name")
                        .map(|n| self.text(n).to_string())
                        .unwrap_or_default(),
                    a.child_by_field_name("value"),
                ),
                // What follows `*args` has no known place.
                "list_splat" => return,
                _ => (String::new(), Some(a)),
            };
            let Some(value) = value.filter(|v| is_dotted(*v)) else {
                continue;
            };
            self.py.handed.push(cgg_core::HandedFunction {
                class: match builds {
                    true => self.text(func).to_string(),
                    false => String::new(),
                },
                method: method.clone(),
                call_byte: call.start_byte() as u32,
                keyword,
                index: i as u32,
                value: self.text(value).to_string(),
                value_byte: value.start_byte() as u32,
                owner: owner.clone(),
            });
        }
    }

    /// Records the names `node` binds ([`Self::bound_names`]). A name
    /// inside a target that it only reads (`xs[i] = v`) counts too: the
    /// list may only say too much is bound.
    fn note_bound_names(&mut self, node: Node, kind: &str) {
        let target = match kind {
            "assignment" | "augmented_assignment" | "for_statement" | "for_in_clause" => {
                node.child_by_field_name("left")
            }
            "named_expression" => node.child_by_field_name("name"),
            "parameters" | "lambda_parameters" | "as_pattern_target" | "case_pattern"
            | "global_statement" => Some(node),
            _ => return,
        };
        let mut stack: Vec<Node> = target.into_iter().collect();
        while let Some(n) = stack.pop() {
            if n.kind() == "identifier" {
                let name = self.text(n).to_string();
                if kind == "global_statement" {
                    self.globals.insert(name.clone());
                }
                self.bound_names.insert(name);
                continue;
            }
            let mut c = n.walk();
            stack.extend(n.named_children(&mut c));
        }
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

    /// Value positions no call encloses, when the run records reference
    /// sites: `return _f`, `yield _f`, a bare decorator `@_deco`, a
    /// default `cb=_f`, a comprehension's value `{k: _f for k in …}`, an
    /// identity test `x is _f`. Each name is recorded the way the call it
    /// would be if invoked is (`_f` bare, `self._m` through `self`),
    /// marked `value_ref` so what it resolves to is a reference edge.
    fn capture_value_positions(&mut self, node: Node) {
        let values: Vec<Node> = match node.kind() {
            "return_statement" | "yield" | "decorator" => {
                let mut c = node.walk();
                node.named_children(&mut c).collect()
            }
            "default_parameter" | "typed_default_parameter" => {
                node.child_by_field_name("value").into_iter().collect()
            }
            "dictionary_comprehension"
            | "list_comprehension"
            | "set_comprehension"
            | "generator_expression" => {
                node.child_by_field_name("body").into_iter().collect()
            }
            "comparison_operator" => {
                let mut c = node.walk();
                let identity = node
                    .children(&mut c)
                    .any(|t| !t.is_named() && matches!(t.kind(), "is" | "is not"));
                if !identity {
                    return;
                }
                let mut c = node.walk();
                node.named_children(&mut c).collect()
            }
            _ => return,
        };
        for v in values {
            self.value_position_ref(v, 0);
        }
    }

    fn value_position_ref(&mut self, v: Node, depth: u8) {
        if depth > 4 {
            return;
        }
        let (name_node, recv) = match v.kind() {
            "identifier" => (v, String::new()),
            "attribute" => {
                let (Some(obj), Some(attr)) = (
                    v.child_by_field_name("object"),
                    v.child_by_field_name("attribute"),
                ) else {
                    return;
                };
                (attr, self.text(obj).to_string())
            }
            "pair" => {
                if let Some(val) = v.child_by_field_name("value") {
                    self.value_position_ref(val, depth + 1);
                }
                return;
            }
            "conditional_expression" => {
                // `a if cond else b`: the condition is not a value.
                let mut c = v.walk();
                let parts: Vec<Node> = v.named_children(&mut c).collect();
                for (i, p) in parts.into_iter().enumerate() {
                    if i != 1 {
                        self.value_position_ref(p, depth + 1);
                    }
                }
                return;
            }
            "tuple"
            | "list"
            | "set"
            | "expression_list"
            | "dictionary"
            | "parenthesized_expression"
            | "boolean_operator" => {
                let mut c = v.walk();
                let parts: Vec<Node> = v.named_children(&mut c).collect();
                for p in parts {
                    self.value_position_ref(p, depth + 1);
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

    /// Capture callables named on the right-hand side of an assignment.
    ///
    /// `DAEMONIZED_TASKS = {'check_status': _check_status}` and
    /// `__setitem__ = __delitem__ = _fail` are references, but no call
    /// encloses them, so the argument-slot pass never sees them.
    ///
    /// Only literal containers and bare names are followed. A call on
    /// the right (`x = compute()`) is left alone: the walker visits it
    /// on its own turn, and descending here as well would emit the
    /// callee twice.
    fn capture_assignment_refs(&mut self, node: Node) {
        let mut cursor = node.walk();
        let assignments: Vec<Node> = node
            .named_children(&mut cursor)
            .filter(|c| matches!(c.kind(), "assignment" | "augmented_assignment"))
            .collect();

        for a in assignments {
            let Some(rhs) = a.child_by_field_name("right") else {
                continue;
            };
            // A URLconf's `handler404 = views.not_found` (or the dotted
            // string `"app.views.not_found"`) names the view Django calls
            // for that error: a registration under the variable's name.
            let error_view = (node.parent().is_some_and(|p| p.kind() == "module"))
                .then(|| a.child_by_field_name("left"))
                .flatten()
                .filter(|l| l.kind() == "identifier")
                .map(|l| self.text(l))
                .filter(|l| {
                    cgg_core::frameworks::rules::DJANGO_ERROR_HANDLERS.contains(l)
                })
                .map(str::to_string);
            if let Some(context) = &error_view
                && rhs.kind() == "string"
            {
                if let Some(r) = self.dotted_string_ref(rhs, context) {
                    self.facts.references.push(r);
                }
                continue;
            }
            if !matches!(
                rhs.kind(),
                "dictionary"
                    | "list"
                    | "tuple"
                    | "set"
                    | "identifier"
                    | "attribute"
                    // `a = b = _fail` nests the second assignment on
                    // the right of the first.
                    | "assignment"
                    // `handler = x or _default_request` and
                    // `handler = a if c else b` name a callable without
                    // a call or a literal container.
                    | "boolean_operator"
                    | "conditional_expression"
                    | "parenthesized_expression"
            ) {
                continue;
            }
            let refs = super::registrar::capture_value_position(
                &self.ctx,
                rhs,
                self.source,
                error_view.as_deref().unwrap_or(""),
            );
            self.facts.references.extend(refs);
        }
    }

    /// A string naming a callable by its dotted path (`"app.views.f"`),
    /// as a value handed to `context`: `f` through the qualifier
    /// `app.views`. `None` for a string that is not such a path.
    fn dotted_string_ref(&self, string: Node, context: &str) -> Option<RefRecord> {
        let text = self.text(string).trim();
        let inner = text
            .strip_prefix(['"', '\''])
            .and_then(|t| t.strip_suffix(['"', '\'']))?;
        let (qualifier, name) = inner.rsplit_once('.')?;
        let ident = |s: &str| {
            !s.is_empty()
                && !s.starts_with(|c: char| c.is_ascii_digit())
                && s.chars().all(|c| c.is_alphanumeric() || c == '_')
        };
        if !ident(name) || !qualifier.split('.').all(ident) {
            return None;
        }
        Some(RefRecord {
            name: name.to_string(),
            receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
            receiver_module: Some(qualifier.to_string()),
            site_line: (string.start_position().row as u32) + 1,
            site_byte: string.start_byte() as u32,
            context: context.to_string(),
            ..Default::default()
        })
    }

    /// Attribute reads that could run a property getter, when the run
    /// records property sites: a call's arguments and keyword values
    /// (`sample_grid(voxel.feats, device=pipeline.device)`), the
    /// right-hand side of an assignment (`uvs = mesh.uv`), and
    /// `return`/`yield` values. The assignment arm also links a variable
    /// to a call on the right (`voxel = pipeline.decode_tex_slat(…)`)
    /// so the property-edge pass can type it from the callee's declared
    /// return type.
    ///
    /// Only reads a declarative table can type are recorded: the object
    /// is a plain identifier (a parameter or local), or a `self.`/`cls.`
    /// path the class-field annotations already know. A call result
    /// (`make().shape`), a subscript's tail (`rows[i].feats`), or a
    /// chain off neither (`a.f.g`) has no declared type to read — the
    /// pass would drop them anyway, so they are never captured.
    fn capture_property_reads(&mut self, node: Node) {
        let reads: Vec<Node> = match node.kind() {
            "call" => {
                let Some(args) = node.child_by_field_name("arguments") else {
                    return;
                };
                let mut c = args.walk();
                args.named_children(&mut c)
                    .flat_map(|a| match a.kind() {
                        "keyword_argument" => a
                            .child_by_field_name("value")
                            .into_iter()
                            .collect::<Vec<_>>(),
                        _ => vec![a],
                    })
                    .collect()
            }
            "assignment" => {
                if let (Some(left), Some(right)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) && left.kind() == "identifier"
                    && right.kind() == "call"
                {
                    let var_name = self.text(left).to_string();
                    if !var_name.is_empty() {
                        self.facts.call_assignments.push(CallAssign {
                            var_name,
                            site_line: right.start_position().row as u32 + 1,
                        });
                    }
                }
                node.child_by_field_name("right").into_iter().collect()
            }
            "return_statement" | "yield" => {
                let mut c = node.walk();
                node.named_children(&mut c).collect()
            }
            _ => return,
        };
        for v in reads {
            self.property_read_ref(v, 0);
        }
    }

    /// One candidate read: an `attribute` on a typeable object, or a
    /// container to descend into. A call is *not* descended into — its
    /// own arguments are captured when the walk reaches that node.
    fn property_read_ref(&mut self, v: Node, depth: u8) {
        if depth > 3 {
            return;
        }
        match v.kind() {
            "attribute" => {
                let (Some(obj), Some(attr)) = (
                    v.child_by_field_name("object"),
                    v.child_by_field_name("attribute"),
                ) else {
                    return;
                };
                let obj_text = self.text(obj);
                let typeable = obj.kind() == "identifier"
                    || obj_text.starts_with("self.")
                    || obj_text.starts_with("cls.");
                if !typeable {
                    return;
                }
                let name = self.text(attr);
                if name.is_empty() {
                    return;
                }
                self.facts.references.push(RefRecord {
                    name: name.to_string(),
                    receiver_hint: obj_text.to_string(),
                    site_line: (attr.start_position().row as u32) + 1,
                    site_byte: attr.start_byte() as u32,
                    property_read: true,
                    ..Default::default()
                });
            }
            // `voxel.shape[1]`: the subscript does not change what
            // is read — the getter runs either way. The grammar names the
            // subscripted expression `value` (attributes use `object`).
            "subscript" => {
                let obj = v
                    .child_by_field_name("value")
                    .or_else(|| v.child_by_field_name("object"));
                if let Some(obj) = obj {
                    self.property_read_ref(obj, depth + 1);
                }
            }
            "tuple"
            | "list"
            | "set"
            | "parenthesized_expression"
            | "boolean_operator"
            | "list_splat"
            | "dictionary_splat" => {
                let mut c = v.walk();
                let parts: Vec<Node> = v.named_children(&mut c).collect();
                for p in parts {
                    self.property_read_ref(p, depth + 1);
                }
            }
            "pair" => {
                if let Some(val) = v.child_by_field_name("value") {
                    self.property_read_ref(val, depth + 1);
                }
            }
            "conditional_expression" => {
                // `a.f if cond else b.g`: the condition is not a value.
                let mut c = v.walk();
                let parts: Vec<Node> = v.named_children(&mut c).collect();
                for (i, p) in parts.into_iter().enumerate() {
                    if i != 1 {
                        self.property_read_ref(p, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }

    /// Typed parameters and a declared return type, for the property-edge
    /// pass only (`--property-edges`): `pipeline: ImagePipeline`
    /// types the receiver `pipeline` of every read in this def;
    /// `-> SparseTensor` types whatever a call to this def is assigned
    /// to. Deliberately not in `local_types` — the type propagator reads
    /// that table for every call in the file, and these tables must not
    /// move an edge an ordinary run resolves its own way.
    fn record_declarative_types(&mut self, node: Node, qn: &str) {
        if let Some(params) = node.child_by_field_name("parameters") {
            let mut c = params.walk();
            for p in params.named_children(&mut c) {
                let (name_node, type_node) = match p.kind() {
                    "typed_parameter" | "typed_default_parameter" => {
                        // `typed_default_parameter` names its field
                        // `name`; a bare `typed_parameter` (`a: Foo`)
                        // does not — the name is its first identifier.
                        let name = p.child_by_field_name("name").or_else(|| {
                            let mut c = p.walk();
                            p.named_children(&mut c).find(|n| n.kind() == "identifier")
                        });
                        (name, p.child_by_field_name("type"))
                    }
                    _ => continue,
                };
                let (Some(name_node), Some(type_node)) = (name_node, type_node) else {
                    continue;
                };
                // `self`/`cls` are typed by their class, never by an
                // annotation someone hung on them.
                let var = self.text(name_node);
                if var.is_empty() || var == "self" || var == "cls" {
                    continue;
                }
                let Some(type_name) = annotation_type_stem(self.text(type_node)) else {
                    continue;
                };
                self.facts.param_types.push(LocalType {
                    var_name: var.to_string(),
                    type_name,
                    scope_byte: node.start_byte() as u32,
                    type_module: String::new(),
                });
            }
        }
        if let Some(ret) = node.child_by_field_name("return_type")
            && let Some(type_name) = annotation_type_stem(self.text(ret))
        {
            self.facts.function_returns.push(FunctionReturn {
                def_qn: qn.to_string(),
                type_name,
            });
        }
    }

    /// A `def` decorated by an in-tree registrar wrapper (`@route("/x")`
    /// where `def route(path): def deco(f): app.add_url_rule(path,
    /// view_func=f) …`; `crate::ExtractCtx::wrapper_registrar`) is handed
    /// to the registrar the wrapper forwards to, with the decorator's
    /// first string as its route.
    fn record_wrapper_decorators(&mut self, def: Node, simple: &str) {
        let Some(p) = def.parent().filter(|p| p.kind() == "decorated_definition") else {
            return;
        };
        let mut c = p.walk();
        let decos: Vec<Node> = p
            .children(&mut c)
            .filter(|d| d.kind() == "decorator")
            .collect();
        for d in decos {
            let Some(expr) = d.named_child(0) else {
                continue;
            };
            let (callee, call) = match expr.kind() {
                "call" => match expr.child_by_field_name("function") {
                    Some(f) => (f, Some(expr)),
                    None => continue,
                },
                _ => (expr, None),
            };
            let Some(target) = self
                .ctx
                .wrapper_target(self.text(callee), expr.start_byte() as u32)
            else {
                continue;
            };
            let route = call
                .map(|c| super::registrar::route_of(c, self.source))
                .unwrap_or_default();
            self.facts.references.push(RefRecord {
                name: simple.to_string(),
                receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                site_line: (def.start_position().row as u32) + 1,
                site_byte: def.start_byte() as u32,
                context: target.registrar.clone(),
                route,
                ..Default::default()
            });
            self.facts
                .view_refs
                .push(super::registrar::wrapper_site(target, def));
        }
    }

    fn record_function(&mut self, node: Node) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let simple = self.text(name_node).to_string();
        if simple.is_empty() {
            return;
        }

        let is_async = node.children(&mut node.walk()).any(|c| c.kind() == "async");

        let decorators = collect_decorators(node, self.source);
        // A decorated `def` sits inside `decorated_definition`, whose
        // start is the first decorator's.
        let decl_start = node
            .parent()
            .filter(|p| p.kind() == "decorated_definition")
            .map(|p| (p.start_position().row as u32 + 1, p.start_byte() as u32));

        // Classify variant:
        //   * inside `class_definition`: method.
        //   * decorator @staticmethod / @classmethod / @property refine it.
        //   * `__init__` -> Constructor; `__del__` -> Destructor.
        // The immediate scope decides. Asking whether *any* enclosing
        // scope is a class made `def _scan()` nested inside a method a
        // method too, and a bare `_scan()` call then never bound to it.
        let inside_class = self.scope_is_class.last().copied().unwrap_or(false);
        let variant = if simple == "__init__" && inside_class {
            DefVariant::Constructor
        } else if simple == "__del__" && inside_class {
            DefVariant::Destructor
        } else if decorators.iter().any(|d| d.contains("staticmethod")) {
            DefVariant::StaticMethod
        } else if decorators.iter().any(|d| d.contains("classmethod")) {
            DefVariant::ClassMethod
        } else if decorators.iter().any(|d| d.contains("property")) {
            DefVariant::Property
        } else if is_async {
            DefVariant::AsyncFunction
        } else if inside_class {
            DefVariant::InherentMethod
        } else {
            DefVariant::FreeFunction
        };

        let qn = qualified_name(&self.scope, &simple);
        let (sl, el) = line_range(node);
        let simple_for_vis = simple.clone();

        if self.ctx.property_sites {
            self.record_declarative_types(node, &qn);
        }

        self.record_wrapper_decorators(node, &simple);
        self.record_splat_params(node);
        self.record_container_defaults(node);
        self.facts.definitions.push(DefRecord {
            simple_name: simple,
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            vis: py_vis(&simple_for_vis),
            test_role: py_test_role(&simple_for_vis, &decorators),
            attributes: decorators,
            decl_start,
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    /// `params = {}` / `xs = []` / `s = "…"` / `d = dict(a=1)` in a
    /// function: the local holds a builtin container, whose methods
    /// (`params.get`, `xs.append`) are no class's of the tree. Recorded
    /// as a scoped type from the end of the statement to the end of the
    /// function, so the receiver reads as `dict` rather than as an
    /// untyped name some in-tree `get` could answer — only when this is
    /// the function's one binding of the name (no parameter, other
    /// assignment, loop target, `with … as`, walrus or `global`).
    fn record_container_local(&mut self, stmt: Node, left: Node, right: Node) {
        if left.kind() != "identifier" {
            return;
        }
        let Some(ty) = self.container_literal_type(right) else {
            return;
        };
        let name = self.text(left).to_string();
        if name.is_empty() {
            return;
        }
        let Some(func) = std::iter::successors(stmt.parent(), |n| n.parent())
            .find(|n| {
                matches!(
                    n.kind(),
                    "function_definition" | "lambda" | "class_definition"
                )
            })
            .filter(|n| n.kind() == "function_definition")
        else {
            return;
        };
        if self.binding_count(func, &name) != 1 {
            return;
        }
        self.facts.scoped_types.push(cgg_core::ScopedType {
            name,
            type_name: ty.to_string(),
            start_byte: stmt.end_byte() as u32,
            end_byte: func.end_byte() as u32,
        });
    }

    /// `*args` and `**kwargs`: whatever the caller passes, the function
    /// receives a tuple and a dict, whose methods (`kwargs.get`,
    /// `kwargs.items`) are no class's of the tree. Recorded as scoped
    /// types over the function, like a container local, when the
    /// function binds the name nowhere else (an annotation types the
    /// elements, not the parameter, so `**kw: Any` counts too).
    fn record_splat_params(&mut self, func: Node) {
        let Some(params) = func.child_by_field_name("parameters") else {
            return;
        };
        let mut c = params.walk();
        let splats: Vec<(String, &'static str)> = params
            .named_children(&mut c)
            .filter_map(|p| {
                // `*args: T` is a typed parameter around the splat.
                let p = if p.kind() == "typed_parameter" {
                    p.named_child(0)?
                } else {
                    p
                };
                let ty = match p.kind() {
                    "list_splat_pattern" => "tuple",
                    "dictionary_splat_pattern" => "dict",
                    _ => return None,
                };
                let id = p.named_child(0).filter(|n| n.kind() == "identifier")?;
                Some((self.text(id).to_string(), ty))
            })
            .collect();
        for (name, ty) in splats {
            if name.is_empty() || self.binding_count(func, &name) != 1 {
                continue;
            }
            self.facts.scoped_types.push(cgg_core::ScopedType {
                name,
                type_name: ty.to_string(),
                start_byte: params.end_byte() as u32,
                end_byte: func.end_byte() as u32,
            });
        }
    }

    /// How often `func` binds `name`: see [`python_bindings`].
    fn binding_count(&mut self, func: Node, name: &str) -> usize {
        if self
            .bindings
            .as_ref()
            .is_none_or(|(id, _)| *id != func.id())
        {
            self.bindings = Some((func.id(), python_bindings(func, self.source)));
        }
        let (_, counts) = self.bindings.as_ref().unwrap();
        counts.get(name).copied().unwrap_or(0)
    }

    /// `def f(opts={})`: nothing declares the parameter's type, but its
    /// default says what the body may do with it. A call of a method the
    /// container has (`opts.get`) is the container's; any other
    /// (`opts.describe()`) keeps the untyped reading. Only for a name the
    /// function binds nowhere else.
    fn record_container_defaults(&mut self, func: Node) {
        let (Some(params), Some(body)) = (
            func.child_by_field_name("parameters"),
            func.child_by_field_name("body"),
        ) else {
            return;
        };
        let mut c = params.walk();
        let mut typed: Vec<(String, &'static str)> = params
            .named_children(&mut c)
            .filter(|p| p.kind() == "default_parameter")
            .filter_map(|p| {
                let id = p.child_by_field_name("name")?;
                let ty = self.container_literal_type(p.child_by_field_name("value")?)?;
                Some((self.text(id).to_string(), ty))
            })
            .collect();
        typed.retain(|(name, _)| self.binding_count(func, name) == 1);
        if typed.is_empty() {
            return;
        }
        let mut stack = vec![body];
        while let Some(n) = stack.pop() {
            if n.kind() == "attribute"
                && let (Some(o), Some(m)) = (
                    n.child_by_field_name("object"),
                    n.child_by_field_name("attribute"),
                )
                && o.kind() == "identifier"
                && let Some((name, ty)) = typed.iter().find(|(t, _)| t == self.text(o))
                && cgg_core::stdlib::is_py_container_method(ty, self.text(m))
            {
                self.facts.scoped_types.push(cgg_core::ScopedType {
                    name: name.clone(),
                    type_name: ty.to_string(),
                    start_byte: n.start_byte() as u32,
                    end_byte: n.end_byte() as u32,
                });
            }
            let mut c = n.walk();
            stack.extend(n.named_children(&mut c));
        }
    }

    /// The builtin container a value expression builds: a literal or
    /// comprehension (`{}`, `[]`, `"…"`), or a call of the builtin
    /// constructor (`dict(a=1)`) in a file that defines no function or
    /// class of that name.
    fn container_literal_type(&self, right: Node) -> Option<&'static str> {
        let ty = match right.kind() {
            "dictionary" | "dictionary_comprehension" => "dict",
            "list" | "list_comprehension" => "list",
            "set" | "set_comprehension" => "set",
            "string" | "concatenated_string" => "str",
            "call" => {
                let func = right.child_by_field_name("function")?;
                if func.kind() != "identifier" {
                    return None;
                }
                match self.text(func) {
                    "dict" => "dict",
                    "list" => "list",
                    "set" => "set",
                    "str" => "str",
                    "frozenset" => "frozenset",
                    "bytearray" => "bytearray",
                    _ => return None,
                }
            }
            _ => return None,
        };
        // A file defining a function or class of that name rebinds it.
        if right.kind() == "call"
            && self.facts.definitions.iter().any(|d| d.simple_name == ty)
        {
            return None;
        }
        Some(ty)
    }

    /// `self.params = {}` in a method: the field holds a builtin
    /// container (recorded as its type, conflict rules as for a
    /// construction), and any other value but `None` marks the field
    /// rebound (`class_field_rebound`).
    fn record_self_container_field(&mut self, left: Node, right: Node) {
        // `self.a, self.b = f()`: each field is rebound.
        if matches!(
            left.kind(),
            "pattern_list" | "tuple_pattern" | "list_pattern"
        ) {
            let mut c = left.walk();
            for el in left.named_children(&mut c) {
                if el.kind() == "attribute"
                    && el
                        .child_by_field_name("object")
                        .is_some_and(|o| self.text(o) == "self")
                    && let Some(attr) = el.child_by_field_name("attribute")
                {
                    let field = self.text(attr).to_string();
                    if let Some(fields) = self.class_callable_fields.last_mut() {
                        fields.insert(field.clone(), None);
                    }
                    if let Some(rebound) = self.class_field_rebound.last_mut() {
                        rebound.insert(field);
                    }
                }
            }
            return;
        }
        if left.kind() != "attribute" {
            return;
        }
        let (Some(obj), Some(attr)) = (
            left.child_by_field_name("object"),
            left.child_by_field_name("attribute"),
        ) else {
            return;
        };
        if self.text(obj) != "self" {
            return;
        }
        let field = self.text(attr).to_string();
        if field.is_empty() {
            return;
        }
        match right.kind() {
            // A name the assigning function binds (a parameter, a local)
            // is a value cgg cannot follow, never the module's function
            // of that name.
            "identifier" => {
                let target = self.text(right).to_string();
                let bound_here = std::iter::successors(left.parent(), |n| n.parent())
                    .find(|n| matches!(n.kind(), "function_definition" | "lambda"))
                    .is_none_or(|f| self.binding_count(f, &target) > 0);
                if bound_here {
                    self.note_param_field(left, &field, &target);
                    if let Some(fields) = self.class_callable_fields.last_mut() {
                        fields.insert(field.clone(), None);
                    }
                } else {
                    self.note_callable_field(field.clone(), String::new(), target);
                }
            }
            "attribute"
                if right
                    .child_by_field_name("object")
                    .is_some_and(|o| self.text(o) == "self") =>
            {
                if let Some(attr) = right.child_by_field_name("attribute") {
                    let target = self.text(attr).to_string();
                    self.note_callable_field(field.clone(), "self".to_string(), target);
                }
            }
            "none" => {}
            // Any other value: the field holds no one function.
            _ => {
                if let Some(fields) = self.class_callable_fields.last_mut() {
                    fields.insert(field.clone(), None);
                }
            }
        }
        if let Some(ty) = self.container_literal_type(right) {
            let annotated = self
                .class_field_annotated
                .last()
                .is_some_and(|a| a.contains(&field));
            if let Some(fields) = self.class_field_types.last_mut()
                && !annotated
            {
                match fields.get(&field) {
                    None => {
                        fields.insert(field, ty.to_string());
                    }
                    Some(t) if t == ty => {}
                    Some(_) => {
                        fields.insert(field, String::new());
                    }
                }
            }
            return;
        }
        let constructed = right.kind() == "call"
            && right
                .child_by_field_name("function")
                .and_then(|f| constructor_type(f, self.source))
                .is_some();
        if !constructed
            && right.kind() != "none"
            && let Some(rebound) = self.class_field_rebound.last_mut()
        {
            rebound.insert(field);
        }
    }

    /// Record that the enclosing class's `field` is bound to `head.target`
    /// (`head` empty for a bare name); a second, different binding leaves
    /// the field with none.
    fn note_callable_field(&mut self, field: String, head: String, target: String) {
        if field.is_empty() || target.is_empty() || field == target && head.is_empty() {
            return;
        }
        let Some(fields) = self.class_callable_fields.last_mut() else {
            return;
        };
        let value = Some((head, target));
        match fields.get(&field) {
            None => {
                fields.insert(field, value);
            }
            Some(v) if *v == value => {}
            Some(_) => {
                fields.insert(field, None);
            }
        }
    }

    /// Class-level `f = helper` / `f = other_method` in the class body.
    fn scan_class_callable_fields(&mut self, class: Node) {
        let Some(body) = class.child_by_field_name("body") else {
            return;
        };
        let mut c = body.walk();
        let stmts: Vec<Node> = body.named_children(&mut c).collect();
        for child in stmts {
            if child.kind() != "expression_statement" {
                continue;
            }
            let Some(stmt) = child.named_child(0).filter(|s| s.kind() == "assignment")
            else {
                continue;
            };
            let (Some(left), Some(right)) = (
                stmt.child_by_field_name("left"),
                stmt.child_by_field_name("right"),
            ) else {
                continue;
            };
            if left.kind() != "identifier"
                || right.kind() != "identifier"
                || stmt.child_by_field_name("type").is_some()
            {
                continue;
            }
            let field = self.text(left).to_string();
            let target = self.text(right).to_string();
            self.note_callable_field(field, String::new(), target);
        }
    }

    /// At class exit: each field bound to a function value
    /// (`class_callable_fields`) becomes a `self.<field>` member alias on
    /// every method of the class (`decl_byte` the method's start), so
    /// `self.f()` is read as the call of what the field holds. A field the
    /// class also defines a method of that name for is skipped.
    fn emit_callable_field_aliases(&mut self) {
        let Some(fields) = self.class_callable_fields.last() else {
            return;
        };
        if fields.is_empty() {
            return;
        }
        let class_qn = self.scope.join(".");
        if class_qn.is_empty() {
            return;
        }
        let methods: Vec<(&str, u32)> = self
            .facts
            .definitions
            .iter()
            .filter(|d| {
                d.qualified_name
                    .rsplit_once('.')
                    .is_some_and(|(owner, _)| owner == class_qn)
            })
            .map(|d| (d.simple_name.as_str(), d.start_byte))
            .collect();
        let mut out = Vec::new();
        for (field, v) in fields {
            let Some((head, target)) = v else {
                continue;
            };
            if methods.iter().any(|(m, _)| m == field) {
                continue;
            }
            // `self.check = self._check` needs `_check` to be the class's.
            if head == "self" && !methods.iter().any(|(m, _)| m == target) {
                continue;
            }
            for (_, start) in &methods {
                out.push(MemberAlias {
                    name: format!("self.{field}"),
                    head: head.clone(),
                    member: target.clone(),
                    decl_byte: *start,
                });
            }
        }
        self.facts.member_aliases.extend(out);
    }

    /// At class exit: a field recorded as a builtin container that some
    /// assignment also binds to another value holds no one type.
    fn drop_rebound_container_fields(&mut self) {
        let (Some(fields), Some(rebound)) = (
            self.class_field_types.last_mut(),
            self.class_field_rebound.last(),
        ) else {
            return;
        };
        for (name, ty) in fields.iter_mut() {
            if rebound.contains(name)
                && cgg_core::stdlib::is_builtin_container_type("python", ty)
            {
                ty.clear();
            }
        }
    }

    fn infer_assignment_type(&mut self, node: Node) {
        // `x = Foo(...)` where Foo starts with uppercase -> x has type Foo
        let assign = node.named_child(0);
        let Some(assign) = assign else { return };
        if assign.kind() != "assignment" {
            return;
        }
        // `self.x: Optional[Foo] = None` in a method declares the field's
        // type as a class-level `x: Foo` does, and wins over assignments
        // the same way.
        if self.record_annotated_self_field(assign) {
            return;
        }
        let left = assign.child_by_field_name("left");
        let right = assign.child_by_field_name("right");
        let (Some(left), Some(right)) = (left, right) else {
            return;
        };
        self.assigns_members |=
            crate::keyed_objects::member_target(left, self.source).is_some();
        self.note_entry_local(assign, left, right);
        self.record_container_local(node, left, right);
        self.record_self_container_field(left, right);
        self.record_annotated_local(node, assign, left, right);
        // `x = a.b.c` — the local is another name for the member read;
        // a bare call through it is that member's call (fork.5). The
        // same-named read (`x = obj.x`) is no alias: the locals walk
        // records no binding for it, so a bare `x()` still names `x`,
        // and none is recorded here either. `x = self.x` is one: a bare
        // `x` never means the member. The decl byte is the
        // statement's — the byte the locals walk reads as the binding's
        // declaration (`scope::FileLocals` matches the two).
        if right.kind() == "attribute" && left.kind() == "identifier" {
            if let (Some(obj), Some(attr)) = (
                right.child_by_field_name("object"),
                right.child_by_field_name("attribute"),
            ) {
                let name = self.text(left).to_string();
                let member = self.text(attr).to_string();
                let head = self.text(obj).to_string();
                if !name.is_empty()
                    && !member.is_empty()
                    && (name != member || crate::locals::is_own_object("self", &head))
                    && !head.is_empty()
                {
                    self.facts.member_aliases.push(MemberAlias {
                        name,
                        head,
                        member,
                        decl_byte: node.start_byte() as u32,
                    });
                }
            }
            return;
        }
        if right.kind() != "call" {
            return;
        }
        let func = right.child_by_field_name("function");
        let Some(func) = func else { return };
        let Some(type_name) = constructor_type(func, self.source) else {
            return;
        };

        if left.kind() == "identifier" {
            let var_name = self.text(left).to_string();
            if var_name.is_empty() {
                return;
            }
            if func.kind() == "attribute"
                && !self.facts.module_typed_locals.contains(&var_name)
            {
                self.facts.module_typed_locals.push(var_name.clone());
            }
            let type_module = constructor_module(self, func).unwrap_or_default();
            // A module's own binding (`hub = Hub()` at the top of the
            // file): another module importing it (`from db import hub`)
            // calls into the class it was built from. Read by the
            // resolver's module index only, which judges the type through
            // this file's imports; the file's own calls keep the reading
            // `local_types` gives them.
            // An annotation names the type when it disagrees with the
            // constructor (`security: Manager = LocalProxy(…)`); a proxy
            // with no annotation stands for something unknown.
            let built = if type_module.is_empty() {
                type_name.clone()
            } else {
                format!("{type_module}.{type_name}")
            };
            let module_type = match assign.child_by_field_name("type") {
                Some(ann) => {
                    let written = self.text(ann);
                    let head = written.split('[').next().unwrap_or(written).trim();
                    if head.rsplit('.').next() == Some(type_name.as_str()) {
                        Some(built)
                    } else {
                        // As written, module path kept: the index judges
                        // the type through the head the file imports.
                        cgg_core::declared_type("python", written)
                            .filter(|t| !t.contains('['))
                            .filter(|t| {
                                t.rsplit('.').next().is_some_and(starts_uppercase)
                            })
                            .map(|t| t.trim().to_string())
                    }
                }
                None => (!cgg_core::stdlib::PROXY_CONSTRUCTORS
                    .contains(&type_name.as_str()))
                .then_some(built),
            };
            if let Some(scope) = node.parent().filter(|p| p.kind() == "module")
                && let Some(module_type) = module_type
                && crate::longest_line_bytes(self.source) <= crate::MINIFIED_LINE_BYTES
            {
                self.facts.module_types.push(cgg_core::ModuleType {
                    var_name: var_name.clone(),
                    type_name: module_type,
                    decl_byte: node.start_byte() as u32,
                    start_byte: scope.start_byte() as u32,
                    end_byte: scope.end_byte() as u32,
                    mutable: true,
                });
            }
            self.facts.local_types.push(LocalType {
                var_name,
                type_name,
                scope_byte: node.start_byte() as u32,
                type_module,
            });
            return;
        }

        // `self.controller = Controller(...)` — instance field. Recorded
        // on the enclosing class and copied onto every method at class
        // exit; the assignment site itself is not a useful scope.
        if left.kind() == "attribute" {
            let Some(obj) = left.child_by_field_name("object") else {
                return;
            };
            let Some(attr) = left.child_by_field_name("attribute") else {
                return;
            };
            if self.text(obj) != "self" {
                return;
            }
            let field = self.text(attr).to_string();
            if field.is_empty() {
                return;
            }
            // A field assigned two different types (`self.game = Game()`
            // here, `self.game = BaseGame()` there) has no single type.
            // Last-write-wins sent every call to whichever assignment
            // came last, so it is left untyped instead (an empty name,
            // skipped at emit). A class-level annotation is the declared
            // type and is never overridden.
            let annotated = self
                .class_field_annotated
                .last()
                .is_some_and(|a| a.contains(&field));
            if let Some(fields) = self.class_field_types.last_mut()
                && !annotated
            {
                match fields.get(&field) {
                    None => {
                        fields.insert(field, type_name);
                    }
                    Some(t) if *t == type_name => {}
                    Some(_) => {
                        fields.insert(field, String::new());
                    }
                }
            }
        }
    }

    /// `x: Foo = make()` in a function: the annotation types the local,
    /// unless the value constructs a class itself (read by the caller).
    /// `x: pkg.Foo` keeps the module path beside the class, as a
    /// constructor written that way does; `x: Outer.Inner` is one class.
    fn record_annotated_local(
        &mut self,
        node: Node,
        assign: Node,
        left: Node,
        right: Node,
    ) {
        let Some(ann) = assign.child_by_field_name("type") else {
            return;
        };
        if left.kind() != "identifier"
            || node.parent().is_none_or(|p| p.kind() == "module")
            || right
                .child_by_field_name("function")
                .is_some_and(|f| constructor_type(f, self.source).is_some())
        {
            return;
        }
        let Some(ty) = cgg_core::declared_type("python", self.text(ann)) else {
            return;
        };
        let segs: Vec<&str> = ty.split('.').collect();
        let Some(at) = segs.iter().position(|s| starts_uppercase(s)) else {
            return;
        };
        if !segs
            .iter()
            .all(|s| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_'))
        {
            return;
        }
        let local = LocalType {
            var_name: self.text(left).to_string(),
            type_name: segs[at..].join("."),
            scope_byte: node.start_byte() as u32,
            type_module: segs[..at].join("."),
        };
        self.facts.local_types.push(local);
    }

    /// `self.<field>: <annotation> [= …]` inside a method: record the
    /// annotated type as the field's declared type. `true` when the
    /// statement was such an annotation (typed or not).
    fn record_annotated_self_field(&mut self, assign: Node) -> bool {
        let Some(ty) = assign.child_by_field_name("type") else {
            return false;
        };
        let Some(left) = assign.child_by_field_name("left") else {
            return false;
        };
        if left.kind() != "attribute" {
            return false;
        }
        let (Some(obj), Some(attr)) = (
            left.child_by_field_name("object"),
            left.child_by_field_name("attribute"),
        ) else {
            return false;
        };
        if self.text(obj) != "self" {
            return false;
        }
        let field = self.text(attr).to_string();
        let Some(stem) = annotation_type_stem(self.text(ty)) else {
            return true;
        };
        if field.is_empty() {
            return true;
        }
        let class_level = self
            .class_field_annotated
            .last()
            .is_some_and(|a| a.contains(&field));
        if !class_level && let Some(fields) = self.class_field_types.last_mut() {
            fields.insert(field.clone(), stem);
            if let Some(a) = self.class_field_annotated.last_mut() {
                a.insert(field);
            }
        }
        true
    }

    /// Copy the enclosing class's instance-field types onto every method
    /// of that class, keyed by the method's start byte so `self.x.m()`
    /// inside `connect` sees a type assigned in `__init__`.
    fn emit_instance_field_types(&mut self) {
        let Some(fields) = self.class_field_types.last() else {
            return;
        };
        if fields.is_empty() {
            return;
        }
        // Full class QN (`mod.Other.App`), not the bare last segment —
        // a nested `class App` must not inherit (or donate) field types
        // from a module-level `class App` in the same file.
        let class_qn = self.scope.join(".");
        if class_qn.is_empty() {
            return;
        }
        let fields: Vec<(String, String)> = fields
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        // The same declarations into the run-wide field table (fork.5):
        // the type propagator's member-chain reading types `window._download`
        // in ANOTHER file through it — the per-method `self._download`
        // local types below stay in this file. The owner is the bare
        // class name, matching the owner segment of a method.
        let owner = class_qn.rsplit('.').next().unwrap_or("").to_string();
        if !owner.is_empty() {
            for (fname, ty) in &fields {
                self.facts.field_types.push(FieldType {
                    owner: owner.clone(),
                    field: fname.clone(),
                    type_name: ty.clone(),
                });
            }
        }
        let starts: Vec<u32> = self
            .facts
            .definitions
            .iter()
            .filter(|d| {
                d.qualified_name
                    .rsplit_once('.')
                    .is_some_and(|(owner, _)| owner == class_qn)
            })
            .map(|d| d.start_byte)
            .collect();
        for start in starts {
            for (fname, ty) in &fields {
                self.facts.local_types.push(LocalType {
                    var_name: format!("self.{fname}"),
                    type_name: ty.clone(),
                    scope_byte: start,
                    type_module: String::new(),
                });
            }
        }
    }

    /// `self.repo = repo` with a parameter `repo: Repo`: the field's type,
    /// for a field nothing else types and every assignment of the class
    /// agrees on (`None` aside), as a [`cgg_core::FIELD_VALUE_SUFFIX`]
    /// local type of each method.
    fn emit_parameter_field_types(&mut self, class: Node) {
        let class_qn = self.scope.join(".");
        let typed = self.class_field_types.last();
        let annotated = self.class_field_annotated.last();
        let fields: Vec<(String, String)> = parameter_field_types(class, self.source)
            .into_iter()
            .filter(|(f, _)| {
                !typed.is_some_and(|t| t.contains_key(f))
                    && !annotated.is_some_and(|a| a.contains(f))
            })
            .collect();
        if fields.is_empty() || class_qn.is_empty() {
            return;
        }
        let starts: Vec<u32> = self
            .facts
            .definitions
            .iter()
            .filter(|d| {
                d.qualified_name
                    .rsplit_once('.')
                    .is_some_and(|(owner, _)| owner == class_qn)
            })
            .map(|d| d.start_byte)
            .collect();
        for scope_byte in starts {
            for (field, ty) in &fields {
                self.facts.local_types.push(LocalType {
                    var_name: format!("self.{field}{}", cgg_core::FIELD_VALUE_SUFFIX),
                    type_name: ty.clone(),
                    scope_byte,
                    type_module: String::new(),
                });
            }
        }
    }

    fn named_lambda(&mut self, node: Node) -> Option<DefRecord> {
        // expression_statement -> assignment (left, right=lambda)
        let assignment = node.named_child(0)?;
        if assignment.kind() != "assignment" {
            return None;
        }
        let left = assignment.child_by_field_name("left")?;
        if left.kind() != "identifier" {
            return None;
        }
        let right = assignment.child_by_field_name("right")?;
        if right.kind() != "lambda" {
            return None;
        }
        let simple = self.text(left).to_string();
        if simple.is_empty() {
            return None;
        }
        let qn = qualified_name(&self.scope, &simple);
        let (sl, el) = line_range(node);
        let vis = py_vis(&simple);
        Some(DefRecord {
            simple_name: simple,
            qualified_name: qn,
            variant: DefVariant::NamedLambda,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            vis,
            attributes: Vec::new(),
            ..Default::default()
        })
    }

    fn record_import(&mut self, node: Node) {
        let text = self.text(node).trim().to_string();
        let site_line = (node.start_position().row as u32) + 1;
        // An import inside a `def` binds its names in that function only.
        // One in a class body binds them in the class namespace, which
        // the class's statements see and its methods (and nested classes)
        // do not: one record per stretch of the body between them.
        let scopes = match super::import_scope(node, &["function_definition"]) {
            Some(span) => vec![Some(span)],
            None => match py_class_body(node) {
                Some(body) => py_class_stretches(body, node.start_byte() as u32)
                    .into_iter()
                    .map(Some)
                    .collect(),
                None => vec![None],
            },
        };
        // `import os, flask`: one record per module, as if each had its
        // own statement.
        for (kind, path, alias) in parse_imports(&text) {
            for scope in &scopes {
                self.facts.imports.push(ImportRecord {
                    scope: *scope,
                    kind: kind.clone(),
                    path: path.clone(),
                    alias: alias.clone(),
                    site_line,
                    site_byte: node.start_byte() as u32,
                });
            }
        }
    }

    /// A call's receiver as source text, with an attribute chain rebuilt
    /// from its parts: `(self\n    .repo\n    .quux())` has receiver
    /// `self.repo`, exactly as the one-line `self.repo.quux()` does. The
    /// raw text kept the line break and indentation, so the self-field
    /// lookup missed and the call fell through to duck typing (FINDINGS
    /// A7). Anything that is not an attribute chain keeps its text.
    fn receiver_text(&self, n: Node) -> String {
        if n.kind() == "attribute"
            && let (Some(obj), Some(attr)) = (
                n.child_by_field_name("object"),
                n.child_by_field_name("attribute"),
            )
        {
            return format!("{}.{}", self.receiver_text(obj), self.text(attr));
        }
        self.text(n).to_string()
    }

    fn ref_from_call(&mut self, node: Node) -> Option<RefRecord> {
        let func = node.child_by_field_name("function")?;
        let mut typed_receiver = false;
        let (name, receiver) = match func.kind() {
            "identifier" => (self.text(func).to_string(), String::new()),
            "attribute" => {
                // a.b.c  -> name=c, receiver=a.b
                let attr = func.child_by_field_name("attribute")?;
                // `(f).m()`, `(await f).m()`, `Foo().m()`: the value or the
                // class the receiver's shape stands for (`crate::receiver`).
                let recv = func
                    .child_by_field_name("object")
                    .map(|n| {
                        let p = crate::receiver::peel("python", n, self.source);
                        match p.type_name() {
                            Some(t) => {
                                typed_receiver = true;
                                t
                            }
                            None => self.receiver_text(p.node),
                        }
                    })
                    .unwrap_or_default();
                (self.text(attr).to_string(), recv)
            }
            _ => return None,
        };
        if name.is_empty() {
            return None;
        }
        let site_line = (node.start_position().row as u32) + 1;
        // Keyword names at the call site. They are the cheapest evidence
        // there is for narrowing duck-typed dispatch: a call passing
        // `data=`/`context=` cannot be reaching a method that takes
        // `w, x, y, z`, and cgg was emitting an edge to every one of them.
        let mut kwargs: Vec<String> = Vec::new();
        if let Some(args) = node.child_by_field_name("arguments") {
            let mut c = args.walk();
            for a in args.named_children(&mut c) {
                if a.kind() == "keyword_argument"
                    && let Some(n) = a.child_by_field_name("name")
                {
                    kwargs.push(self.text(n).to_string());
                }
            }
        }
        Some(RefRecord {
            name,
            receiver_hint: receiver,
            site_line,
            site_byte: node.start_byte() as u32,
            kwargs,
            typed_receiver,
            ..Default::default()
        })
    }
}

/// Keep a value-position name only where Python's scoping says it can be
/// a function: a bare name the file defines or imports, `self.x` /
/// `cls.x`, or an attribute of an imported module (`views.handler`).
///
/// In a value position `return x`, `obj.attr` and `x is y` are data far
/// more often than functions. A bare name the file neither defines nor
/// imports is a global or builtin, and an attribute of a variable is a
/// field read; resolving either as a call would bind an unrelated
/// same-named function elsewhere, or record doubt against it.
fn retain_scoped_value_refs(facts: &mut FileFacts) {
    if !facts.references.iter().any(|r| r.value_ref) {
        return;
    }
    let mut bound: BTreeSet<String> = facts
        .definitions
        .iter()
        .map(|d| d.simple_name.clone())
        .collect();
    for imp in &facts.imports {
        if imp.kind == "from-import" {
            for item in imp.alias.split(',') {
                let item = item.trim();
                let name = item.rsplit_once(" as ").map_or(item, |(_, a)| a.trim());
                bound.insert(name.to_string());
            }
        } else if !imp.alias.is_empty() {
            bound.insert(imp.alias.clone());
        } else {
            for item in imp.path.split(',') {
                let head = item.trim().split('.').next().unwrap_or("");
                bound.insert(head.to_string());
            }
        }
    }
    facts.references.retain(|r| {
        if !r.value_ref {
            return true;
        }
        let rh = r.receiver_hint.as_str();
        if rh.is_empty() {
            return bound.contains(&r.name);
        }
        let head = rh.split('.').next().unwrap_or("");
        matches!(rh, "self" | "cls") || bound.contains(head)
    });
}

/// Whether the names a Python file binds are the ones it shows: not in a
/// notebook (`%run`) or a view template (its host passes them in), nor
/// where a star import, `globals()` or an executed file may bind more, nor
/// where part of the file did not parse.
fn binds_only_what_it_shows(
    ctx: &crate::ExtractCtx<'_>,
    path: &Path,
    tree: &Tree,
    source: &[u8],
) -> bool {
    let text = std::str::from_utf8(source).unwrap_or("");
    !ctx.is_template()
        && path
            .extension()
            .is_none_or(|e| ["py", "pyi", "pyw"].iter().any(|k| e == *k))
        && !tree.root_node().has_error()
        && !["globals()", "exec(", "execfile(", "%run"]
            .iter()
            .any(|w| text.contains(w))
}

/// `a`, `a.b`, `a.b.c`.
fn is_dotted(n: Node) -> bool {
    match n.kind() {
        "identifier" => true,
        "attribute" => n.child_by_field_name("object").is_some_and(is_dotted),
        _ => false,
    }
}

/// A dict entry, as `HOOKS["load"]` with any key but a plain string
/// written `_`: a subscript, `HOOKS.get(key)`, or a subscript of a dict
/// written in place.
fn entry_text(n: Node, source: &[u8]) -> Option<String> {
    let (dict, key) = match n.kind() {
        "subscript" => {
            if n.named_child_count() != 2 {
                return None;
            }
            (
                n.child_by_field_name("value")?,
                n.child_by_field_name("subscript")?,
            )
        }
        "call" => {
            let f = n
                .child_by_field_name("function")
                .filter(|f| f.kind() == "attribute")?;
            if f.child_by_field_name("attribute")?.utf8_text(source).ok()? != "get" {
                return None;
            }
            (
                f.child_by_field_name("object")?,
                n.child_by_field_name("arguments")?.named_child(0)?,
            )
        }
        _ => return None,
    };
    let dict = if dict.kind() == "dictionary" {
        crate::keyed_objects::inline_dict(dict)
    } else if is_dotted(dict) {
        dict.utf8_text(source).ok()?.to_string()
    } else {
        return None;
    };
    // A number indexes a list, a slice makes one.
    if matches!(
        key.kind(),
        "integer" | "unary_operator" | "slice" | "keyword_argument"
    ) {
        return None;
    }
    let key = plain_string(key, source)
        .filter(|k| !k.contains(['"', '\\', '[', ']', ':', ',']))
        .map_or("_".to_string(), |k| format!("\"{k}\""));
    Some(format!("{dict}[{key}]"))
}

/// Drops what cannot name a dict or a function: an entry of a dict the
/// file neither builds nor imports, an argument that is no definition or
/// import of the file.
fn keep_nameable(py: &mut cgg_core::PyFacts, facts: &FileFacts) {
    if py.entry_calls.is_empty() && py.entry_names.is_empty() && py.handed.is_empty() {
        return;
    }
    let named = crate::keyed_objects::named_functions(facts);
    let built: BTreeSet<&str> = facts
        .keyed_objects
        .iter()
        .map(|o| o.container.as_str())
        .collect();
    let head = |s: &str| s.split('.').next().unwrap_or(s).to_string();
    let known = |entry: &str| {
        let dict = entry.split('[').next().unwrap_or(entry);
        built.contains(dict) || named.contains(head(dict).as_str())
    };
    py.entry_calls.retain(|(_, _, e)| known(e));
    py.entry_names.retain(|n| known(&n.entry));
    let own: BTreeSet<&str> = facts
        .definitions
        .iter()
        .map(|d| d.simple_name.as_str())
        .collect();
    py.handed.retain(|h| {
        let v = head(&h.value);
        match h.value.strip_prefix("self.") {
            Some(name) => h.method.is_empty() || own.contains(name),
            None => v != "self" && named.contains(v.as_str()),
        }
    });
}

/// [`cgg_core::PyFacts::unbound_calls`].
fn unbound_calls(facts: &FileFacts, bound: &BTreeSet<String>) -> Vec<String> {
    let mut imported: BTreeSet<&str> = BTreeSet::new();
    for i in &facts.imports {
        let (path, alias) = (i.path.trim(), i.alias.trim());
        if i.kind == "from-import" {
            for item in alias.split(',') {
                let item = item.trim();
                imported.insert(item.rsplit_once(" as ").map_or(item, |(_, a)| a.trim()));
            }
        } else if alias.is_empty() {
            imported.insert(path.split('.').next().unwrap_or(path));
        } else {
            imported.insert(alias);
        }
    }
    if imported.contains("*") {
        return Vec::new();
    }
    let defined: BTreeSet<&str> = facts
        .definitions
        .iter()
        .map(|d| d.simple_name.as_str())
        .chain(
            facts
                .classes
                .iter()
                .filter_map(|c| c.class_qn.rsplit('.').next()),
        )
        .collect();
    let names: BTreeSet<&str> = facts
        .references
        .iter()
        .filter(|r| r.receiver_hint.is_empty() && !r.dot_call)
        .map(|r| r.name.as_str())
        .filter(|n| !bound.contains(*n) && !imported.contains(n) && !defined.contains(n))
        .collect();
    names.into_iter().map(str::to_string).collect()
}

/// An import statement on one line, its comments gone: `from m import (  #
/// noqa: E402` opens a list whose first name is on the next line.
fn plain_import(text: &str) -> String {
    let words: Vec<&str> = text
        .lines()
        .flat_map(|l| l.split('#').next().unwrap_or(l).split_whitespace())
        .filter(|w| *w != "\\")
        .collect();
    words.join(" ").replace(" import(", " import (")
}

/// Every import an `import` statement makes, as [`parse_import`] reads
/// one: `import os, flask` imports two modules and `import a as x, b as
/// y` two aliases, each its own `(kind, path, alias)`. A `from` import
/// is one record whatever it names (its items stay one list).
fn parse_imports(text: &str) -> Vec<(String, String, String)> {
    let plain = plain_import(text);
    let text = plain.as_str();
    if !text.starts_with("from ")
        && let Some(rest) = text.strip_prefix("import ")
        && rest.contains(',')
    {
        // A line continuation or parentheses are not part of a name.
        let rest = rest.replace(['\\', '(', ')'], " ");
        let out: Vec<_> = rest
            .split(',')
            .map(|item| item.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|item| !item.is_empty())
            .map(|item| parse_import(&format!("import {item}")))
            .collect();
        if !out.is_empty() {
            return out;
        }
    }
    vec![parse_import(text)]
}

fn parse_import(text: &str) -> (String, String, String) {
    // `import a.b as c` | `from x import y as z` (`import a, b`:
    // [`parse_imports`])
    if let Some(rest) = text.strip_prefix("from ")
        && let Some((module, items)) = rest.split_once(" import ")
    {
        // The module goes under `path`; the items list, as one blob the
        // resolver splits on commas, under `alias`. A parenthesised list —
        // `from m import (a, b as c)`, and its multi-line form with a
        // trailing comma — must lose its parentheses and line breaks here,
        // or the first item reaches the resolver as `(a` and the last as
        // `b)` and neither ever binds. Every call through such a name then
        // fell to the same-name fan-out, and past `--fanout-cap` to
        // nothing, which reported live functions as unreferenced.
        let items = items
            .trim()
            .trim_start_matches('(')
            .trim_end_matches(')')
            .replace('\\', " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let items = items.trim().trim_end_matches(',').trim().to_string();
        return ("from-import".into(), module.trim().to_string(), items);
    }
    if let Some(rest) = text.strip_prefix("import ") {
        let r = rest.trim();
        if let Some((lhs, alias)) = r.split_once(" as ") {
            return (
                "import".into(),
                lhs.trim().to_string(),
                alias.trim().to_string(),
            );
        }
        return ("import".into(), r.to_string(), String::new());
    }
    ("import".into(), text.to_string(), String::new())
}

fn qualified_name(scope: &[String], simple: &str) -> String {
    let mut parts: Vec<&str> = scope.iter().map(|s| s.as_str()).collect();
    parts.push(simple);
    parts.join(".")
}

fn line_range(node: Node) -> (u32, u32) {
    let start = (node.start_position().row as u32) + 1;
    let end = (node.end_position().row as u32) + 1;
    (start, end)
}

fn collect_decorators(node: Node, source: &[u8]) -> Vec<String> {
    // In tree-sitter-python a decorated function lives inside
    // `decorated_definition`, where previous siblings are `decorator`
    // nodes. The `function_definition` child stands on its own here;
    // we check the parent.
    let mut out = Vec::new();
    let mut parent = node.parent();
    if let Some(p) = parent
        && p.kind() == "decorated_definition"
    {
        let mut c = p.walk();
        for child in p.children(&mut c) {
            if child.kind() == "decorator" {
                out.push(child.utf8_text(source).unwrap_or("").trim().to_string());
            }
        }
        return out;
    }
    parent = node.prev_sibling();
    while let Some(s) = parent {
        if s.kind() == "decorator" {
            out.push(s.utf8_text(source).unwrap_or("").trim().to_string());
            parent = s.prev_sibling();
        } else {
            break;
        }
    }
    out.reverse();
    out
}

/// A decorator applied by hand: `app.route("/x")(view)`,
/// `mcp.tool()(search)`, `register_for_llm(description=d)(f)` at module
/// level is `@app.route("/x")` on `view`. The decorator text is added to
/// the attributes of the one module-level function of this file the
/// outer call names, so attribute rules read it as they read the written
/// decorator. A function another module defines, a name the file
/// defines twice, and a call inside a function (which runs only when
/// that function does) are left alone.
fn apply_curried_decorators(
    facts: &mut FileFacts,
    root: Node,
    source: &[u8],
    tree_files: Option<&crate::TreeFiles>,
) {
    let mut applied: Vec<(String, String)> = Vec::new();
    let mut c = root.walk();
    for stmt in root.named_children(&mut c) {
        if stmt.kind() != "expression_statement" {
            continue;
        }
        let Some(outer) = stmt.named_child(0).filter(|n| n.kind() == "call") else {
            continue;
        };
        let Some(inner) = outer
            .child_by_field_name("function")
            .filter(|f| f.kind() == "call")
        else {
            continue;
        };
        let Some(args) = outer.child_by_field_name("arguments") else {
            continue;
        };
        let mut ac = args.walk();
        let named: Vec<Node> = args.named_children(&mut ac).collect();
        let [target] = named.as_slice() else {
            continue;
        };
        if target.kind() != "identifier" {
            continue;
        }
        let (Ok(name), Ok(deco)) = (target.utf8_text(source), inner.utf8_text(source))
        else {
            continue;
        };
        applied.push((name.to_string(), format!("@{}", deco.trim())));
    }
    if applied.is_empty() {
        return;
    }
    let module = module_name(&facts.path, tree_files);
    for (name, deco) in applied {
        let qn = format!("{module}.{name}");
        let mut hits = facts
            .definitions
            .iter_mut()
            .filter(|d| d.simple_name == name && d.qualified_name == qn);
        if let (Some(d), None) = (hits.next(), hits.next()) {
            d.attributes.push(deco);
        }
    }
}

fn starts_uppercase(s: &str) -> bool {
    cgg_core::looks_like_type_name(s)
}

/// The fields `class`'s methods assign from an annotated parameter and
/// from nothing else but `None`, with the annotation (`ak.Producer`).
fn parameter_field_types(class: Node, source: &[u8]) -> BTreeMap<String, String> {
    let text = |n: Node| n.utf8_text(source).unwrap_or("");
    // Field → its type; `None` once an assignment says something else.
    let mut fields: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut bound = None;
    let mut stack: Vec<(Node, Option<Node>)> = class
        .child_by_field_name("body")
        .map(|b| (b, None))
        .into_iter()
        .collect();
    while let Some((n, func)) = stack.pop() {
        let mut c = n.walk();
        for k in n.named_children(&mut c) {
            match k.kind() {
                "class_definition" | "lambda" => continue,
                "function_definition" => {
                    stack.push((k, Some(k)));
                    continue;
                }
                _ => stack.push((k, func)),
            }
            if !matches!(k.kind(), "assignment" | "augmented_assignment") {
                continue;
            }
            let Some(left) = k.child_by_field_name("left") else {
                continue;
            };
            let mut lc = left.walk();
            let targets: Vec<Node> = if left.kind() == "attribute" {
                vec![left]
            } else {
                left.named_children(&mut lc).collect()
            };
            let right = k.child_by_field_name("right");
            for t in targets {
                let (Some(obj), Some(attr)) = (
                    t.child_by_field_name("object"),
                    t.child_by_field_name("attribute"),
                ) else {
                    continue;
                };
                if text(obj) != "self" {
                    continue;
                }
                if right.is_some_and(|r| r.kind() == "none") {
                    continue;
                }
                let ty = right
                    .filter(|r| {
                        r.kind() == "identifier"
                            && k.kind() == "assignment"
                            && left.kind() == "attribute"
                    })
                    .zip(func)
                    .filter(|(r, f)| {
                        if bound.as_ref().is_none_or(|(id, _)| *id != f.id()) {
                            bound = Some((f.id(), python_bindings(*f, source)));
                        }
                        bound
                            .as_ref()
                            .is_some_and(|(_, c)| c.get(text(*r)) == Some(&1))
                    })
                    .and_then(|(r, f)| parameter_annotation(f, text(r), source));
                fields
                    .entry(text(attr).to_string())
                    .and_modify(|have| {
                        if *have != ty {
                            *have = None;
                        }
                    })
                    .or_insert(ty);
            }
        }
    }
    fields
        .into_iter()
        .filter_map(|(f, t)| t.map(|t| (f, t)))
        .collect()
}

/// The class `func` annotates its parameter `name` with, qualifier kept.
fn parameter_annotation(func: Node, name: &str, source: &[u8]) -> Option<String> {
    let params = func.child_by_field_name("parameters")?;
    let mut c = params.walk();
    let param = params.named_children(&mut c).find(|p| {
        let id = p.child_by_field_name("name").or_else(|| p.named_child(0));
        matches!(p.kind(), "typed_parameter" | "typed_default_parameter")
            && id.is_some_and(|i| {
                i.kind() == "identifier" && i.utf8_text(source) == Ok(name)
            })
    })?;
    let raw = param.child_by_field_name("type")?.utf8_text(source).ok()?;
    let ty = cgg_core::declared_type("python", raw)?.trim();
    let plain = ty
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'));
    (plain && starts_uppercase(ty.rsplit('.').next().unwrap_or(ty)))
        .then(|| ty.to_string())
}

/// How many times `func` (its parameters and body, nested functions
/// included) binds each name: parameters, assignment and augmented
/// assignment targets (inside tuples and lists too), `for` and
/// comprehension targets, `with … as`, `:=`, `except … as`, `import …
/// as`, `global`/`nonlocal`, and nested `def`/`class` names. Counted
/// over-generously: two or more means "not one binding".
fn python_bindings<'s>(
    func: Node,
    source: &'s [u8],
) -> std::collections::HashMap<&'s str, usize> {
    let mut counts = std::collections::HashMap::new();
    let mut cursor = func.walk();
    let mut names = Vec::new();
    let mut stack = vec![func];
    while let Some(n) = stack.pop() {
        let at = match n.kind() {
            "assignment" | "augmented_assignment" | "for_statement" | "for_in_clause" => {
                n.child_by_field_name("left")
            }
            "named_expression" => n.child_by_field_name("name"),
            "as_pattern_target" | "global_statement" | "nonlocal_statement"
            | "parameters" | "lambda_parameters" | "aliased_import" => Some(n),
            "function_definition" | "class_definition" if n != func => {
                n.child_by_field_name("name")
            }
            _ => None,
        };
        names.extend(at);
        while let Some(n) = names.pop() {
            match n.kind() {
                "identifier" => {
                    if let Ok(t) = n.utf8_text(source) {
                        *counts.entry(t).or_default() += 1;
                    }
                }
                "attribute" | "subscript" => {}
                _ => names.extend(n.named_children(&mut cursor)),
            }
        }
        stack.extend(n.named_children(&mut cursor));
    }
    counts
}

/// The bases of `class A(make_base()):` that a call computes, as written
/// (whitespace collapsed): the class the call returns is known only at
/// run time. Kept with its parentheses, the way the JS/TS `class-bases`
/// view records a mixin call, so a reader can tell it from a class name:
/// none matches a class, and the `self` lookup in `intra_file` reads the
/// chain as open rather than closed.
fn computed_bases(class: Node, source: &[u8]) -> Vec<String> {
    let Some(supers) = class.child_by_field_name("superclasses") else {
        return Vec::new();
    };
    let mut c = supers.walk();
    supers
        .named_children(&mut c)
        .filter(|n| n.kind() == "call")
        .filter_map(|n| n.utf8_text(source).ok())
        .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|t| !t.is_empty() && t.len() <= 200)
        .collect()
}

fn constructor_type(func: Node, source: &[u8]) -> Option<String> {
    let name = match func.kind() {
        "identifier" => func.utf8_text(source).ok()?.to_string(),
        "attribute" => func
            .child_by_field_name("attribute")
            .and_then(|a| a.utf8_text(source).ok())
            .map(|s| s.to_string())?,
        _ => return None,
    };
    if starts_uppercase(&name) {
        Some(name)
    } else {
        None
    }
}

/// The module qualifier a constructor call is written with:
/// `pkg.samplers.Sampler(...)` → `pkg.samplers`, `Demo(...)` →
/// `None`. The qualifier travels with the assigned local's type so the
/// resolver can tell two same-named classes apart by where their files
/// sit (a bare spelling names no module and disambiguates nothing).
/// Counts the names bound at module level (assignments, augmented
/// assignments and `for` targets outside every function and class) into
/// `counts`, and collects every name a `global` statement declares.
fn module_rebinds(
    root: Node,
    src: &[u8],
    counts: &mut BTreeMap<String, u32>,
    globals: &mut BTreeSet<String>,
) {
    let mut cursor = root.walk();
    // How deep the walk is, and at what depth it entered a function or class.
    let (mut depth, mut inner) = (0usize, usize::MAX);
    loop {
        let node = cursor.node();
        let mut enter = true;
        match node.kind() {
            "global_statement" => {
                let mut c = node.walk();
                for id in node.named_children(&mut c) {
                    if id.kind() == "identifier"
                        && let Ok(t) = id.utf8_text(src)
                    {
                        globals.insert(t.to_string());
                    }
                }
                enter = false;
            }
            "function_definition" | "class_definition" | "lambda" if inner > depth => {
                inner = depth;
            }
            "assignment" | "augmented_assignment" | "for_statement" if inner > depth => {
                if let Some(left) = node.child_by_field_name("left") {
                    bound_names(left, src, counts);
                }
            }
            _ => {}
        }
        if enter && cursor.goto_first_child() {
            depth += 1;
            continue;
        }
        loop {
            if inner == depth {
                inner = usize::MAX;
            }
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return;
            }
            depth -= 1;
        }
    }
}

/// The plain names a binding target writes (`a`, `a, b`, `(a, [b])`).
fn bound_names(target: Node, src: &[u8], counts: &mut BTreeMap<String, u32>) {
    match target.kind() {
        "identifier" => {
            if let Ok(t) = target.utf8_text(src) {
                *counts.entry(t.to_string()).or_default() += 1;
            }
        }
        "pattern_list"
        | "tuple_pattern"
        | "list_pattern"
        | "parenthesized_expression"
        | "list_splat_pattern"
        | "tuple"
        | "list" => {
            let mut c = target.walk();
            for n in target.named_children(&mut c) {
                bound_names(n, src, counts);
            }
        }
        _ => {}
    }
}

fn constructor_module(walker: &Walker, func: Node) -> Option<String> {
    if func.kind() != "attribute" {
        return None;
    }
    let obj = func.child_by_field_name("object")?;
    let module = walker.receiver_text(obj);
    (!module.is_empty()).then_some(module)
}

/// The class an annotation types its value as: `Foo`, `mod.Foo`,
/// `Optional[Foo]`, `Foo | None`, `"Foo"` are all `Foo`
/// ([`cgg_core::declared_type`]; the transparent wrappers are the stdlib
/// table's). A container (`list[Foo]`, `dict[str, Foo]`, `Sequence[Foo]`)
/// is not: `self.items.clear()` on a `list[Foo]` runs `list.clear`, and
/// typing the field as `Foo` would bind it to `Foo.clear` if one exists.
/// A union of two real types (`Foo | Bar`) is neither, and is left
/// untyped rather than guessed.
fn annotation_type_stem(raw: &str) -> Option<String> {
    let t = cgg_core::declared_type("python", raw)?;
    if t.contains('[') {
        return None;
    }
    let stem = t.rsplit('.').next().unwrap_or(t).trim();
    if starts_uppercase(stem) {
        Some(stem.to_string())
    } else {
        None
    }
}

/// Scan the class body for `name: Type` annotations and record them as
/// instance-field types.  This is the standalone class-body scan that
/// does not require `ClassFieldDecl` infrastructure.
fn scan_class_annotations(
    class: tree_sitter::Node,
    source: &[u8],
    fields: &mut BTreeMap<String, String>,
) {
    let Some(body) = class.child_by_field_name("body") else {
        return;
    };
    let mut c = body.walk();
    for child in body.named_children(&mut c) {
        let stmt = if child.kind() == "expression_statement" {
            child.named_child(0)
        } else {
            Some(child)
        };
        let Some(stmt) = stmt else {
            continue;
        };
        if stmt.kind() != "assignment" {
            continue;
        }
        record_annotated_instance_field(stmt, source, fields);
    }
}

fn record_annotated_instance_field(
    node: tree_sitter::Node,
    source: &[u8],
    fields: &mut BTreeMap<String, String>,
) {
    let left = node
        .child_by_field_name("left")
        .or_else(|| node.named_child(0));
    let Some(left) = left else {
        return;
    };
    if left.kind() != "identifier" {
        return;
    }
    let Ok(name) = left.utf8_text(source) else {
        return;
    };
    if name.is_empty() {
        return;
    }
    let Some(ty) = node.child_by_field_name("type") else {
        return;
    };
    let Ok(raw) = ty.utf8_text(source) else {
        return;
    };
    let Some(stem) = annotation_type_stem(raw) else {
        return;
    };
    fields.insert(name.to_string(), stem);
}

/// Generic class-level `name = Type(...)` extraction.
///
/// Records every assignment at class body level whose RHS is a call.
/// Framework-agnostic: the Python plugin records what it sees, and
/// framework rules interpret it (e.g. Kivy's rule uses these to
/// recognise `on_<field>` methods as property observers).
fn collect_class_fields(
    class: tree_sitter::Node,
    source: &[u8],
    scope: &[String],
    facts: &mut FileFacts,
) {
    let Some(body) = class.child_by_field_name("body") else {
        return;
    };
    let class_qn = scope.join(".");
    let mut c = body.walk();
    for child in body.named_children(&mut c) {
        if child.kind() != "expression_statement" {
            continue;
        }
        let Some(assign) = child.named_child(0) else {
            continue;
        };
        if assign.kind() != "assignment" {
            continue;
        }
        let Some(left) = assign.child_by_field_name("left") else {
            continue;
        };
        if left.kind() != "identifier" {
            continue;
        }
        let Some(right) = assign.child_by_field_name("right") else {
            continue;
        };
        if right.kind() != "call" {
            continue;
        }
        let Some(func) = right.child_by_field_name("function") else {
            continue;
        };
        let type_name = match func.kind() {
            "identifier" => func.utf8_text(source).unwrap_or(""),
            "attribute" => func
                .child_by_field_name("attribute")
                .and_then(|a| a.utf8_text(source).ok())
                .unwrap_or(""),
            _ => "",
        };
        if type_name.is_empty() {
            continue;
        }
        let Ok(field_name) = left.utf8_text(source) else {
            continue;
        };
        if field_name.is_empty() {
            continue;
        }
        facts.class_fields.push(cgg_core::ClassFieldDecl {
            class_qn: class_qn.clone(),
            field_name: field_name.to_string(),
            type_name: type_name.to_string(),
            line: (assign.start_position().row as u32) + 1,
        });
    }
}

/// Python has no visibility keyword; the underscore convention is the
/// language's actual, universally-followed rule.
fn py_vis(simple: &str) -> cgg_core::Vis {
    if simple.starts_with("__") && simple.ends_with("__") {
        cgg_core::Vis::Public // dunder: part of the protocol surface
    } else if simple.starts_with('_') {
        cgg_core::Vis::Private
    } else {
        cgg_core::Vis::Public
    }
}

/// pytest / unittest lifecycle hook names.
const PY_FIXTURES: &[&str] = &[
    "setUp",
    "tearDown",
    "setUpClass",
    "tearDownClass",
    "setup_module",
    "teardown_module",
    "setup_function",
    "teardown_function",
    "setup_class",
    "teardown_class",
    "setup_method",
    "teardown_method",
];

/// Decide a Python definition's test role.
///
/// Decorator evidence applies everywhere — `@pytest.fixture` is
/// unambiguous wherever it appears. Name evidence is weaker, so it is a
/// separate, softer signal.
fn py_test_role(simple: &str, decorators: &[String]) -> Option<cgg_core::TestRole> {
    for d in decorators {
        let k = d.trim().trim_start_matches('@');
        let k = k.split('(').next().unwrap_or(k).trim();
        if k == "pytest.fixture" || k == "fixture" {
            return Some(cgg_core::TestRole::Fixture);
        }
        if k.starts_with("pytest.mark") {
            return Some(cgg_core::TestRole::Case);
        }
    }
    if PY_FIXTURES.contains(&simple) {
        return Some(cgg_core::TestRole::Fixture);
    }
    if simple.starts_with("test_") {
        return Some(cgg_core::TestRole::Case);
    }
    None
}

/// Names listed in a module's `__all__`.
///
/// Only the literal list/tuple form is read. `__all__ += [...]` and
/// `__all__.extend(...)` are deliberately out of scope: following them
/// means evaluating the module, and a wrong answer here would silently
/// mark real findings as exported.
fn py_dunder_all(tree: &tree_sitter::Tree, source: &[u8]) -> Vec<cgg_core::ExportRecord> {
    let text = |n: tree_sitter::Node| -> String {
        String::from_utf8_lossy(&source[n.byte_range()]).to_string()
    };
    let mut out = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        let mut c = n.walk();
        stack.extend(n.children(&mut c));
        if n.kind() != "assignment" {
            continue;
        }
        let Some(lhs) = n.child_by_field_name("left") else {
            continue;
        };
        if text(lhs).trim() != "__all__" {
            continue;
        }
        let Some(rhs) = n.child_by_field_name("right") else {
            continue;
        };
        let mut rc = rhs.walk();
        for e in rhs.children(&mut rc) {
            if !e.kind().contains("string") {
                continue;
            }
            let name = text(e).trim().trim_matches(['"', '\'']).to_string();
            if !name.is_empty() {
                out.push(cgg_core::ExportRecord {
                    name,
                    kind: "__all__".into(),
                    target: String::new(),
                });
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name == b.name);
    out
}

/// The body (`block`) of the class an import statement is written in
/// directly, not inside a `def` of it.
fn py_class_body(node: Node) -> Option<Node> {
    let mut cur = node.parent();
    while let Some(n) = cur {
        match n.kind() {
            "function_definition" => return None,
            "class_definition" => return n.child_by_field_name("body"),
            _ => {}
        }
        cur = n.parent();
    }
    None
}

/// The stretches of a class body from byte `from` to its end that are
/// not inside the body of a method or a nested class (whose scopes do
/// not see the class namespace).
fn py_class_stretches(body: Node, from: u32) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut start = from;
    let mut c = body.walk();
    for child in body.named_children(&mut c) {
        let inner = if child.kind() == "decorated_definition" {
            child.child_by_field_name("definition")
        } else {
            Some(child)
        };
        // Only the body: decorators, defaults, annotations and bases are
        // evaluated in the class namespace.
        let Some(inner_body) = inner
            .filter(|d| matches!(d.kind(), "function_definition" | "class_definition"))
            .and_then(|d| d.child_by_field_name("body"))
        else {
            continue;
        };
        let (s, e) = (inner_body.start_byte() as u32, inner_body.end_byte() as u32);
        if e <= start {
            continue;
        }
        if s > start {
            out.push((start, s));
        }
        start = e;
    }
    let end = body.end_byte() as u32;
    if end > start {
        out.push((start, end));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract_with(path: &str, src: &str) -> FileFacts {
        extract_in(&crate::ExtractCtx::plain(), path, src)
    }

    fn extract_in(ctx: &crate::ExtractCtx<'_>, path: &str, src: &str) -> FileFacts {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_python::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(src, None).unwrap();
        PythonPlugin.extract(
            ctx,
            FileId::new(0),
            &PathBuf::from(path),
            &tree,
            src.as_bytes(),
        )
    }

    fn extract(src: &str) -> FileFacts {
        extract_with("m.py", src)
    }

    fn extract_refs(src: &str) -> FileFacts {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_python::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(src, None).unwrap();
        PythonPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(true),
            FileId::new(0),
            &PathBuf::from("m.py"),
            &tree,
            src.as_bytes(),
        )
    }

    fn extract_props(src: &str) -> FileFacts {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_python::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(src, None).unwrap();
        PythonPlugin.extract(
            &crate::ExtractCtx::plain().with_property_sites(true),
            FileId::new(0),
            &PathBuf::from("m.py"),
            &tree,
            src.as_bytes(),
        )
    }

    /// Property reads in the positions that matter: call arguments,
    /// keyword values, an assignment's right-hand side, a subscript's
    /// object. Only typeable objects — a plain identifier or a
    /// `self.`/`cls.` path — are recorded.
    /// A builtin container bound once in a function types its local
    /// there; a name bound twice, a parameter and a module-level
    /// binding do not.
    #[test]
    fn container_literals_bound_once_are_scoped_types() {
        let f = extract(
            "def h(p):\n    d = {}\n    xs = [1]\n    s = 'a'\n    e = dict(a=1)\n    p = []\n    r = {}\n    r = make()\n    for q in xs:\n        pass\n    q = []\n\nm = {}\n",
        );
        let mut got: Vec<(&str, &str)> = f
            .scoped_types
            .iter()
            .map(|t| (t.name.as_str(), t.type_name.as_str()))
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec![("d", "dict"), ("e", "dict"), ("s", "str"), ("xs", "list")]
        );
    }

    #[test]
    fn property_reads_captured_from_typeable_objects() {
        let src = "\
import vendor.sparse as sp
class Pipe:
    @property
    def device(self): ...
def process(self, pipeline: Pipe, texture_slat: sp.SparseTensor):
    sample_grid(voxel.feats, voxel.coords, device=pipeline.device)
    width = voxel.shape[1]
    uvs = mesh.uv
    return self.texture
";
        let f = extract_props(src);
        let mut got: Vec<(String, String)> = f
            .references
            .iter()
            .filter(|r| r.property_read)
            .map(|r| (r.receiver_hint.clone(), r.name.clone()))
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("mesh".to_string(), "uv".to_string()),
                ("pipeline".to_string(), "device".to_string()),
                ("self".to_string(), "texture".to_string()),
                ("voxel".to_string(), "coords".to_string()),
                ("voxel".to_string(), "feats".to_string()),
                ("voxel".to_string(), "shape".to_string()),
            ]
        );
    }

    /// Reads with no declarative type to consult are not captured: a
    /// call result, a chained tail off neither self nor a name, a
    /// subscript's tail.
    #[test]
    fn untypeable_property_reads_are_not_captured() {
        let src = "\
def f(make, rows, a):
    g(make().shape)
    h(rows[i].feats)
    return a.f.g
";
        let f = extract_props(src);
        assert!(
            f.references.iter().all(|r| !r.property_read),
            "{:?}",
            f.references
        );
    }

    /// Typed parameters land in `param_types` (self excepted, primitives
    /// and containers untyped), a named return in `function_returns`.
    #[test]
    fn declarative_types_recorded_for_the_property_pass() {
        let src = "\
class Pipe:
    def process(self, pipeline: Pipe, count: int, opt: Optional[Foo] = None) -> SparseTensor:
    def other(self) -> int:
        return count
";
        let f = extract_props(src);
        let params: Vec<(String, String)> = f
            .param_types
            .iter()
            .map(|lt| (lt.var_name.clone(), lt.type_name.clone()))
            .collect();
        assert_eq!(
            params,
            vec![
                ("pipeline".to_string(), "Pipe".to_string()),
                ("opt".to_string(), "Foo".to_string()),
            ]
        );
        let rets: Vec<(String, String)> = f
            .function_returns
            .iter()
            .map(|fr| (fr.def_qn.clone(), fr.type_name.clone()))
            .collect();
        assert_eq!(
            rets,
            vec![("m.Pipe.process".to_string(), "SparseTensor".to_string())]
        );
    }

    /// An assignment whose right side is a call links the variable to the
    /// call's line; non-calls are not linked.
    #[test]
    fn call_assignments_link_variable_to_call_line() {
        let src = "\
def f(obj, make):
    voxel = obj.decode_tex_slat(slat)
    plain = make()
    count = 5
    return voxel
";
        let f = extract_props(src);
        let got: Vec<(String, u32)> = f
            .call_assignments
            .iter()
            .map(|ca| (ca.var_name.clone(), ca.site_line))
            .collect();
        // The source literal starts with a newline, so these are lines 2 and 3.
        assert_eq!(
            got,
            vec![("voxel".to_string(), 2), ("plain".to_string(), 3)]
        );
    }

    /// The flag-off contract: an ordinary run records none of this, so
    /// its facts and its graph are byte-identical to before the feature.
    #[test]
    fn property_sites_off_records_nothing() {
        let src = "\
class Pipe:
    def process(self, pipeline: Pipe) -> SparseTensor:
        sample_grid(voxel.feats, device=pipeline.device)
        voxel = pipeline.decode_tex_slat(slat)
";
        let f = extract(src);
        assert!(f.references.iter().all(|r| !r.property_read));
        assert!(f.param_types.is_empty());
        assert!(f.function_returns.is_empty());
        assert!(f.call_assignments.is_empty());
    }

    /// B3: value positions no call encloses.
    #[test]
    fn value_positions_are_value_refs() {
        let src = "def _deco(f): pass\ndef _dflt(): pass\ndef _comp(): pass\ndef _lc(): pass\ndef _ident(): pass\ndef _eq(): pass\ndef _y(): pass\ndef _alt(): pass\nx = 1\n@_deco\ndef f(cb=_dflt):\n    x = {k: _comp for k in ks}\n    y = [_lc for _ in ks]\n    if x is _ident: pass\n    if x == _eq: pass\n    yield _y\n    return self._ret if c else _alt\n";
        let f = extract_refs(src);
        let mut got: Vec<(String, String)> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.receiver_hint.clone(), r.name.clone()))
            .collect();
        got.sort();
        let mut want: Vec<(String, String)> = [
            ("", "_deco"),
            ("", "_dflt"),
            ("", "_comp"),
            ("", "_lc"),
            ("", "_ident"),
            ("", "_y"),
            ("self", "_ret"),
            ("", "_alt"),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        want.sort();
        // `x == _eq` is a comparison, not an identity test; the
        // conditional's condition `c` is not a value; `x` in `x is _ident`
        // is a variable the file does not define as a function.
        assert_eq!(got, want);
        let plain = extract(src);
        assert!(plain.references.iter().all(|r| !r.value_ref));
    }

    /// Near miss: a name the file neither defines nor imports, and an
    /// attribute of a variable, are data in a value position.
    #[test]
    fn unscoped_value_positions_are_not_value_refs() {
        let src = "import views\ndef f(obj):\n    if obj is undefined_global: pass\n    yield obj.attr\n    return views.handler\n";
        let f = extract_refs(src);
        let got: Vec<(String, String)> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.receiver_hint.clone(), r.name.clone()))
            .collect();
        assert_eq!(got, vec![("views".to_string(), "handler".to_string())]);
    }

    /// `a = b = _f` nests the second assignment on the right of the first.
    #[test]
    fn chained_assignment_names_its_value() {
        let f = extract("a = b = _chain\n");
        assert!(
            f.references.iter().any(
                |r| r.name == "_chain" && r.receiver_hint == cgg_core::VALUE_REF_HINT
            ),
            "{:?}",
            f.references
        );
    }

    /// The name other modules import the file by, for the resolver to map
    /// an import onto the file (FINDINGS A5). A package's `__init__.py` is
    /// importable as the package itself.
    #[test]
    fn packages_hold_the_importable_module_name() {
        let tmp = std::env::temp_dir()
            .join(format!("__cgg_py_importable_{}", std::process::id()));
        let pkg = tmp.join("pkg");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(pkg.join("__init__.py"), "").unwrap();
        let files =
            crate::TreeFiles::new([pkg.join("__init__.py")], std::slice::from_ref(&tmp));
        let ctx = crate::ExtractCtx::plain().with_tree_files(&files);
        let module =
            |f: &str| extract_in(&ctx, &pkg.join(f).to_string_lossy(), "x = 1\n");
        let (init, jobs) = (module("__init__.py"), module("jobs.py"));
        std::fs::remove_dir_all(&tmp).ok();
        assert_eq!(init.packages, vec!["pkg".to_string()]);
        assert_eq!(jobs.packages, vec!["pkg.jobs".to_string()]);
        assert_eq!(extract("x = 1\n").packages, vec!["m".to_string()]);
    }

    /// Names captured as value references (a callable passed as a
    /// value), not as calls.
    fn value_refs(f: &FileFacts) -> Vec<&str> {
        f.references
            .iter()
            .filter(|r| r.receiver_hint == cgg_core::VALUE_REF_HINT)
            .map(|r| r.name.as_str())
            .collect()
    }

    /// A callable passed to an ordinary, non-registrar call is a real
    /// reference. Before this was captured, every one of these read as
    /// a `High`-confidence dead-code finding.
    #[test]
    fn value_ref_in_ordinary_call_is_captured() {
        let f = extract(
            "def _validate_key(ctx, param, value):\n    return value\n\n\
             click.option('--key', callback=_validate_key)\n",
        );
        assert!(
            value_refs(&f).contains(&"_validate_key"),
            "`callback=_validate_key` is a reference; got {:?}",
            value_refs(&f)
        );
    }

    /// `ConfigAttribute[timedelta](get_converter=_make_timedelta)` —
    /// the callee is a subscript, so nothing names it. The arguments
    /// are still references; flask's two `_make_timedelta` definitions
    /// were reported dead on exactly this shape.
    #[test]
    fn value_ref_survives_an_unnameable_callee() {
        let f = extract(
            "def _make_timedelta(v):\n    return v\n\n\
             x = ConfigAttribute[timedelta]('KEY', get_converter=_make_timedelta)\n",
        );
        assert!(
            value_refs(&f).contains(&"_make_timedelta"),
            "a call on a subscript still has arguments; got {:?}",
            value_refs(&f)
        );
    }

    /// The ungated pass must not manufacture routing claims: strings in
    /// an ordinary call are data, and only the framework rules can tell
    /// `'photos#index'` from a log message.
    #[test]
    fn ordinary_call_strings_are_not_captured() {
        let f = extract("def h():\n    pass\n\nlogger.warning('h')\n");
        let strings: Vec<&str> = f
            .references
            .iter()
            .filter(|r| r.receiver_hint == cgg_core::STRING_REF_HINT)
            .map(|r| r.name.as_str())
            .collect();
        assert!(
            strings.is_empty(),
            "an ordinary call must not emit string refs; got {strings:?}"
        );
    }

    /// A registrar called through a file-level alias is captured as the
    /// registrar it stands for.
    #[test]
    fn a_registrar_alias_is_captured_as_the_registrar() {
        let f = extract(
            "def index():\n    pass\n\n\
             register = app.add_url_rule\n\
             register('/x', view_func=index)\n",
        );
        assert!(
            f.references.iter().any(|r| r.name == "index"
                && r.receiver_hint == cgg_core::VALUE_REF_HINT
                && r.context == "app.add_url_rule"
                && r.route == "/x"),
            "{:?}",
            f.references
        );
    }

    /// A registrar verb goes through `capture`, which emits a superset.
    /// Running both passes would double every record.
    #[test]
    fn registrar_call_value_refs_are_not_duplicated() {
        let f = extract(
            "def list_users(req):\n    pass\n\n\
             app.route('/users', list_users)\n",
        );
        let n = value_refs(&f)
            .iter()
            .filter(|n| **n == "list_users")
            .count();
        assert_eq!(n, 1, "expected exactly one record, got {n}");
    }

    /// A dispatch table names its handlers in a value position that no
    /// call encloses.
    #[test]
    fn value_refs_in_an_assigned_dict_are_captured() {
        let f = extract(
            "def _check_status():\n    pass\n\ndef _fetch_updates():\n    pass\n\n\
             DAEMONIZED_TASKS = {\n    'check_status': _check_status,\n\
             \x20   'fetch_updates': _fetch_updates,\n}\n",
        );
        let v = value_refs(&f);
        assert!(
            v.contains(&"_check_status") && v.contains(&"_fetch_updates"),
            "dispatch-table values are references; got {v:?}"
        );
    }

    /// A call on the right-hand side is visited by the walker on its own
    /// turn. Descending into it here as well would emit the callee twice.
    #[test]
    fn assignment_to_a_call_does_not_double_count() {
        let f = extract("def compute():\n    return 1\n\nx = compute()\n");
        let n = f.references.iter().filter(|r| r.name == "compute").count();
        assert_eq!(n, 1, "expected one record for `compute`, got {n}");
    }

    #[test]
    fn free_functions() {
        let f = extract("def a():\n    b()\n\ndef b():\n    pass\n");
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(names.contains(&"m.a"), "got: {names:?}");
        assert!(names.contains(&"m.b"), "got: {names:?}");
        let refs: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(refs.contains(&"b"));
    }

    #[test]
    fn class_methods_get_class_in_name() {
        let src = r#"
class Foo:
    def bar(self):
        self.baz()
    def baz(self):
        pass
"#;
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(names.contains(&"m.Foo.bar"), "got: {names:?}");
        assert!(names.contains(&"m.Foo.baz"), "got: {names:?}");
    }

    #[test]
    fn static_and_class_methods_are_variants() {
        let src = r#"
class C:
    @staticmethod
    def s(): pass
    @classmethod
    def c(cls): pass
    @property
    def p(self): return 1
"#;
        let f = extract(src);
        let by: std::collections::HashMap<_, _> = f
            .definitions
            .iter()
            .map(|d| (d.simple_name.clone(), d.variant))
            .collect();
        assert_eq!(by["s"], DefVariant::StaticMethod);
        assert_eq!(by["c"], DefVariant::ClassMethod);
        assert_eq!(by["p"], DefVariant::Property);
    }

    #[test]
    fn named_lambda_is_callable() {
        let f = extract("inc = lambda x: x + 1\ninc(1)\n");
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(names.contains(&"m.inc"), "got: {names:?}");
        let defs_by_name: std::collections::HashMap<_, _> = f
            .definitions
            .iter()
            .map(|d| (d.simple_name.clone(), d.variant))
            .collect();
        assert_eq!(defs_by_name["inc"], DefVariant::NamedLambda);
    }

    #[test]
    fn parenthesised_from_import_binds_every_name() {
        // The reporter's exact shape: first name unaliased, the rest
        // aliased, multi-line, trailing comma.
        let (kind, path, items) = parse_import(
            "from client import (\n    create_remediation_request,\n    _create_client as _create_local_client,\n    _get_endpoint as _get_local_endpoint,\n)",
        );
        assert_eq!(kind, "from-import");
        assert_eq!(path, "client");
        assert_eq!(
            items,
            "create_remediation_request, _create_client as _create_local_client, _get_endpoint as _get_local_endpoint"
        );
        let (_, _, one_line) = parse_import("from m import (a, b as c)");
        assert_eq!(one_line, "a, b as c");
        let (_, _, plain) = parse_import("from m import a, b as c");
        assert_eq!(plain, "a, b as c");
    }

    #[test]
    fn imports_parsed() {
        let src = "import a.b\nimport c as d\nfrom x import y as z\n";
        let f = extract(src);
        assert_eq!(f.imports.len(), 3);
        assert_eq!(f.imports[0].kind, "import");
        assert_eq!(f.imports[0].path, "a.b");
        assert_eq!(f.imports[1].path, "c");
        assert_eq!(f.imports[1].alias, "d");
        assert_eq!(f.imports[2].kind, "from-import");
        assert_eq!(f.imports[2].path, "x");
        assert_eq!(f.imports[2].alias, "y as z");
    }

    /// `import os, flask` imports two modules: one record each, so the
    /// second is seen by framework detection and module resolution.
    #[test]
    fn a_multi_module_import_is_one_record_per_module() {
        let src = "import os, flask\nimport json as j, mylib.sub as m\nimport a, \\\n    b\nfrom x import y, z\n";
        let f = extract(src);
        let got: Vec<(&str, &str, &str)> = f
            .imports
            .iter()
            .map(|i| (i.kind.as_str(), i.path.as_str(), i.alias.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("import", "os", ""),
                ("import", "flask", ""),
                ("import", "json", "j"),
                ("import", "mylib.sub", "m"),
                ("import", "a", ""),
                ("import", "b", ""),
                // A `from` import names one module, whatever it lists.
                ("from-import", "x", "y, z"),
            ]
        );
    }

    #[test]
    fn method_calls_captured() {
        let src = "class C:\n    def m(self): self.n()\n    def n(self): pass\n";
        let f = extract(src);
        let refs: Vec<&RefRecord> = f.references.iter().collect();
        assert!(
            refs.iter()
                .any(|r| r.name == "n" && r.receiver_hint == "self"),
            "got: {refs:?}"
        );
    }

    #[test]
    fn init_is_constructor() {
        let src = "class X:\n    def __init__(self): pass\n    def __del__(self): pass\n";
        let f = extract(src);
        let by: std::collections::HashMap<_, _> = f
            .definitions
            .iter()
            .map(|d| (d.simple_name.clone(), d.variant))
            .collect();
        assert_eq!(by["__init__"], DefVariant::Constructor);
        assert_eq!(by["__del__"], DefVariant::Destructor);
    }

    #[test]
    fn async_function() {
        let f = extract("async def a():\n    pass\n");
        assert_eq!(f.definitions[0].variant, DefVariant::AsyncFunction);
    }

    #[test]
    fn nested_function_qualified_name() {
        let src = "def outer():\n    def inner():\n        pass\n";
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(names.contains(&"m.outer.inner"), "got: {names:?}");
    }

    #[test]
    fn class_field_declarations_are_extracted() {
        let f = extract(
            "class Label:\n\
             \x20   text = StringProperty('')\n\
             \x20   size = NumericProperty(0)\n\
             \x20   plain = 42\n\
             \x20   def on_text(self, instance, value):\n\
             \x20       pass\n",
        );
        assert_eq!(
            f.class_fields.len(),
            2,
            "only RHS-is-call assignments: {:?}",
            f.class_fields
        );
        assert!(
            f.class_fields
                .iter()
                .any(|cf| cf.field_name == "text" && cf.type_name == "StringProperty"),
            "text field: {:?}",
            f.class_fields
        );
        assert!(
            f.class_fields
                .iter()
                .any(|cf| cf.field_name == "size" && cf.type_name == "NumericProperty"),
            "size field: {:?}",
            f.class_fields
        );
        assert!(
            f.class_fields
                .iter()
                .all(|cf| cf.class_qn.contains("Label")),
            "class_qn must name the class: {:?}",
            f.class_fields
        );
    }

    #[test]
    fn underscore_prefixed_subclass_records_base_types() {
        let f = extract(
            "class _MarkerHoverToolTip(ToolTipButton):\n    def on_mouse_pos(self, *args):\n        pass\n",
        );
        let d = f
            .definitions
            .iter()
            .find(|d| d.simple_name == "on_mouse_pos")
            .expect("on_mouse_pos");
        assert_eq!(d.base_types, ["ToolTipButton"], "bases: {:?}", d.base_types);
        assert_eq!(
            d.variant,
            DefVariant::InherentMethod,
            "a `_Class` method must not be classified as a free function"
        );
    }

    #[test]
    fn self_field_constructor_is_copied_onto_every_method() {
        let f = extract(
            "class App:\n    def __init__(self):\n        self.controller = Controller()\n    def connect(self):\n        self.controller.open()\n",
        );
        let connect = f
            .definitions
            .iter()
            .find(|d| d.simple_name == "connect")
            .expect("connect");
        assert!(
            f.local_types.iter().any(|t| {
                t.var_name == "self.controller"
                    && t.type_name == "Controller"
                    && t.scope_byte == connect.start_byte
            }),
            "connect should see self.controller: Controller; types: {:?}",
            f.local_types
        );
        let open = f
            .references
            .iter()
            .find(|r| r.name == "open")
            .expect("open");
        assert_eq!(open.receiver_hint, "self.controller");
    }

    #[test]
    fn self_field_constructor_types_also_reach_the_field_table() {
        // fork.5: the declarations the class copies onto its methods
        // also enter the run-wide field table, so ANOTHER file's
        // `window._download` chain can type hop by hop.
        let f = extract(
            "class App:\n    def __init__(self):\n        self.controller = Controller()\n",
        );
        let ft = f
            .field_types
            .iter()
            .find(|t| t.field == "controller")
            .expect("field type recorded");
        assert_eq!(ft.owner, "App");
        assert_eq!(ft.type_name, "Controller");
    }

    #[test]
    fn a_member_read_alias_is_recorded_for_the_resolver() {
        // fork.5: `real_launch = window._download.launch_worker` — a
        // bare call through the local is the member's call. The decl
        // byte is the statement's, the byte the locals walk reads as
        // the binding's declaration, so the resolver can match the two.
        let src = "def test_it():\n    window = MainWindow()\n    real_launch = window._download.launch_worker\n    real_launch(1)\n";
        let f = extract(src);
        let a = f
            .member_aliases
            .iter()
            .find(|a| a.name == "real_launch")
            .expect("alias recorded");
        assert_eq!(a.head, "window._download");
        assert_eq!(a.member, "launch_worker");
        assert_eq!(
            a.decl_byte,
            src.find("real_launch =").unwrap() as u32,
            "decl byte is the statement start"
        );
        // The same-named read is no alias: `x = obj.x` shadows nothing
        // (the locals walk records no binding), so a bare `x()` still
        // names `x` — none is recorded here either.
        let g = extract("def run(obj):\n    handler = obj.handler\n    handler()\n");
        assert!(
            !g.member_aliases.iter().any(|a| a.name == "handler"),
            "same-member read must not be recorded as an alias"
        );
        let own = extract(
            "class C:\n    def run(self):\n        load = self.load\n        load()\n",
        );
        assert!(own.member_aliases.iter().any(|a| a.name == "load"));
    }

    #[test]
    fn a_module_qualified_constructor_keeps_its_qualifier() {
        // `sampler = pkg.samplers.Sampler(...)`: the local's type is
        // the class stem (owner lookups key on it) with the module it was
        // written through carried beside, so two same-named classes in
        // different modules can be told apart by where their files sit.
        let f = extract(
            "def f(model):\n    sampler = pkg.samplers.Sampler(model, steps=10)\n    return sampler.sample(model)\n",
        );
        let t = f
            .local_types
            .iter()
            .find(|t| t.var_name == "sampler")
            .expect("sampler typed");
        assert_eq!(t.type_name, "Sampler");
        assert_eq!(t.type_module, "pkg.samplers");
        assert!(
            f.module_typed_locals.iter().any(|v| v == "sampler"),
            "a module-qualified constructor is a weak rewrite: {:?}",
            f.module_typed_locals
        );
        // A bare constructor spelling names no module and disambiguates
        // nothing.
        let g = extract("def f():\n    demo = Demo()\n    return demo.run()\n");
        let t = g
            .local_types
            .iter()
            .find(|t| t.var_name == "demo")
            .expect("demo typed");
        assert_eq!(t.type_name, "Demo");
        assert_eq!(t.type_module, "");
        assert!(g.module_typed_locals.is_empty());
    }

    #[test]
    fn a_wrapped_attribute_chain_receiver_matches_the_one_line_form() {
        // FINDINGS A7: the receiver was the object's raw text, line
        // breaks and indentation included, so `self\n.repo` missed the
        // `self.repo` field type and fell through to duck typing.
        let f = extract(
            "class A:\n    def m(self):\n        (self\n            .repo  # why\n            .quux())\n\
             \x20       (self.inner\n            .repo\n            .quux())\n\
             \x20       self.repo.quux()\n",
        );
        let recv: Vec<&str> = f
            .references
            .iter()
            .filter(|r| r.name == "quux")
            .map(|r| r.receiver_hint.as_str())
            .collect();
        assert_eq!(recv, vec!["self.repo", "self.inner.repo", "self.repo"]);
    }

    #[test]
    fn a_receiver_that_is_not_an_attribute_chain_keeps_its_text() {
        // Near miss: calls, subscripts and literals are recorded as
        // written, as before. A parenthesised receiver is the value
        // inside it (FINDINGS C2), as in the one-line form.
        let f = extract(
            "def f(x):\n    x.a(1, 2).m()\n    x[0].m()\n    \"s\".m()\n    (x).m()\n    x.a().b.m()\n",
        );
        let recv: Vec<&str> = f
            .references
            .iter()
            .filter(|r| r.name == "m")
            .map(|r| r.receiver_hint.as_str())
            .collect();
        assert_eq!(recv, vec!["x.a(1, 2)", "x[0]", "\"s\"", "x", "x.a().b"]);
    }

    #[test]
    fn class_annotation_is_an_instance_field_type() {
        let f = extract(
            "class Panel:\n    controller: Controller\n    def go(self):\n        self.controller.open()\n",
        );
        let go = f
            .definitions
            .iter()
            .find(|d| d.simple_name == "go")
            .expect("go");
        assert!(
            f.local_types.iter().any(|t| {
                t.var_name == "self.controller"
                    && t.type_name == "Controller"
                    && t.scope_byte == go.start_byte
            }),
            "annotation missed; types: {:?}",
            f.local_types
        );
    }

    #[test]
    fn annotation_type_stem_skips_none_in_union() {
        assert_eq!(annotation_type_stem("None | Foo"), Some("Foo".to_string()));
        assert_eq!(annotation_type_stem("Foo | None"), Some("Foo".to_string()));
        assert_eq!(
            annotation_type_stem("Optional[Foo]"),
            Some("Foo".to_string())
        );
        assert_eq!(annotation_type_stem("module.Foo"), Some("Foo".to_string()));
        assert_eq!(annotation_type_stem("int"), None);
        assert_eq!(annotation_type_stem("None"), None);
        assert_eq!(annotation_type_stem(""), None);
    }

    #[test]
    fn nested_class_does_not_share_instance_field_types_with_same_named_outer() {
        let f = extract(
            "class App:\n    def __init__(self):\n        self.controller = Controller()\n    def connect(self):\n        pass\n\
             class Other:\n    class App:\n        def __init__(self):\n            self.panel = Panel()\n        def go(self):\n            pass\n",
        );
        let connect = f
            .definitions
            .iter()
            .find(|d| {
                d.qualified_name.ends_with(".App.connect")
                    && !d.qualified_name.contains(".Other.")
            })
            .expect("App.connect");
        let go = f
            .definitions
            .iter()
            .find(|d| d.qualified_name.contains(".Other.App.go"))
            .expect("Other.App.go");
        assert!(
            f.local_types.iter().any(|t| {
                t.var_name == "self.controller"
                    && t.type_name == "Controller"
                    && t.scope_byte == connect.start_byte
            }),
            "outer App.connect should see controller; types: {:?}",
            f.local_types
        );
        assert!(
            !f.local_types.iter().any(|t| {
                t.var_name == "self.controller" && t.scope_byte == go.start_byte
            }),
            "nested Other.App.go must not inherit outer App fields; types: {:?}",
            f.local_types
        );
        assert!(
            f.local_types.iter().any(|t| {
                t.var_name == "self.panel"
                    && t.type_name == "Panel"
                    && t.scope_byte == go.start_byte
            }),
            "nested Other.App.go should see panel; types: {:?}",
            f.local_types
        );
        assert!(
            !f.local_types.iter().any(|t| {
                t.var_name == "self.panel" && t.scope_byte == connect.start_byte
            }),
            "outer App.connect must not inherit nested App fields; types: {:?}",
            f.local_types
        );
    }

    #[test]
    fn value_ref_on_the_right_of_or_is_captured() {
        let f = extract(
            "def _default_request():\n    return 1\n\n\
             handler = x or _default_request\n",
        );
        assert!(
            value_refs(&f).contains(&"_default_request"),
            "`x or _default_request` is a reference; got {:?}",
            value_refs(&f)
        );
    }

    #[test]
    fn a_field_assigned_two_types_is_left_untyped_unless_annotated() {
        let f = extract(
            "class App:\n    def a(self):\n        self.game = Game()\n    def b(self):\n        self.game = BaseGame()\n    def c(self):\n        self.same = Game()\n    def d(self):\n        self.same = Game()\n",
        );
        assert!(
            !f.local_types.iter().any(|t| t.var_name == "self.game"),
            "{:?}",
            f.local_types
        );
        assert!(
            f.local_types
                .iter()
                .any(|t| t.var_name == "self.same" && t.type_name == "Game")
        );
        let f = extract(
            "class App:\n    game: BaseGame\n    def a(self):\n        self.game = Game()\n",
        );
        assert!(
            f.local_types
                .iter()
                .all(|t| t.var_name != "self.game" || t.type_name == "BaseGame"),
            "{:?}",
            f.local_types
        );
        assert!(f.local_types.iter().any(|t| t.var_name == "self.game"));
    }

    #[test]
    fn a_duplicated_function_local_class_is_never_a_receiver_type() {
        let f = extract(
            "class Top:\n    pass\n\ndef test_a():\n    class _Local(Top):\n        pass\n    s = _Local()\n    t = Top()\n    s.run()\n\ndef test_b():\n    class _Local(Top):\n        pass\n\ndef test_c():\n    class _Unique(Top):\n        pass\n    u = _Unique()\n",
        );
        assert!(
            f.local_types
                .iter()
                .any(|t| t.var_name == "u" && t.type_name == "_Unique"),
            "a unique function-local class is typed: {:?}",
            f.local_types
        );
        assert!(
            !f.local_types.iter().any(|t| t.type_name == "_Local"),
            "{:?}",
            f.local_types
        );
        assert!(
            f.local_types
                .iter()
                .any(|t| t.var_name == "t" && t.type_name == "Top"),
            "{:?}",
            f.local_types
        );
    }

    #[test]
    fn function_nested_in_a_method_is_not_a_method() {
        let f = extract(
            "class Plain:\n    def build(self):\n        def _scan(x):\n            return x\n        return _scan(1)\n\nclass _Private:\n    def build(self):\n        def _scan(x):\n            return x\n        return _scan(1)\n",
        );
        for d in f.definitions.iter().filter(|d| d.simple_name == "_scan") {
            assert_eq!(d.variant, DefVariant::FreeFunction, "{}", d.qualified_name);
        }
        for d in f.definitions.iter().filter(|d| d.simple_name == "build") {
            assert_eq!(
                d.variant,
                DefVariant::InherentMethod,
                "{}",
                d.qualified_name
            );
        }
    }

    #[test]
    fn annotation_stem_unwraps_optional_but_not_containers() {
        assert_eq!(
            annotation_type_stem("Controller").as_deref(),
            Some("Controller")
        );
        assert_eq!(
            annotation_type_stem("Optional[Controller]").as_deref(),
            Some("Controller")
        );
        assert_eq!(
            annotation_type_stem("typing.Optional[Controller]").as_deref(),
            Some("Controller")
        );
        assert_eq!(
            annotation_type_stem("Controller | None").as_deref(),
            Some("Controller")
        );
        assert_eq!(
            annotation_type_stem("\"Controller\"").as_deref(),
            Some("Controller")
        );
        assert_eq!(
            annotation_type_stem("Optional['Controller']").as_deref(),
            Some("Controller")
        );
        assert_eq!(
            annotation_type_stem("ui.Controller").as_deref(),
            Some("Controller")
        );
        // A container's element type is not the field's type.
        assert_eq!(annotation_type_stem("list[Controller]"), None);
        assert_eq!(annotation_type_stem("dict[str, Controller]"), None);
        assert_eq!(annotation_type_stem("Sequence[Controller]"), None);
        // Two candidate types is no type.
        assert_eq!(annotation_type_stem("Controller | Other"), None);
        assert_eq!(annotation_type_stem("Union[Controller, Other]"), None);
        assert_eq!(annotation_type_stem("int"), None);
    }

    #[test]
    fn container_annotation_does_not_type_the_field() {
        let f = extract(
            "class Panel:\n    items: list[Controller]\n    def go(self):\n        self.items.clear()\n",
        );
        assert!(
            !f.local_types.iter().any(|t| t.var_name == "self.items"),
            "list[Controller] must not type self.items as Controller: {:?}",
            f.local_types
        );
    }

    #[test]
    fn every_class_records_its_bases_even_without_methods() {
        let f = extract(
            "class Base:\n    def run(self):\n        pass\n\nclass Middle(Base):\n    pass\n\nclass Leaf(Middle):\n    def run(self):\n        pass\n",
        );
        let by_qn: std::collections::BTreeMap<_, _> = f
            .classes
            .iter()
            .map(|c| (c.class_qn.as_str(), c.base_types.clone()))
            .collect();
        assert_eq!(by_qn.get("m.Base"), Some(&vec![]));
        assert_eq!(by_qn.get("m.Middle"), Some(&vec!["Base".to_string()]));
        assert_eq!(by_qn.get("m.Leaf"), Some(&vec!["Middle".to_string()]));
    }

    #[test]
    fn a_computed_base_is_recorded_as_the_call() {
        let f = extract(
            "class A(Base, make_base(), six.with_metaclass(\n    M, B)):\n    pass\n",
        );
        assert_eq!(
            f.classes[0].base_types,
            ["Base", "make_base()", "six.with_metaclass( M, B)"]
        );
    }

    #[test]
    fn splat_parameters_are_scoped_containers_unless_rebound() {
        let f = extract(
            "def f(a, *args, **kw):\n    return kw\n\ndef g(**kw):\n    kw = 1\n",
        );
        let got: Vec<(&str, &str)> = f
            .scoped_types
            .iter()
            .map(|t| (t.name.as_str(), t.type_name.as_str()))
            .collect();
        assert_eq!(got, [("args", "tuple"), ("kw", "dict")]);
    }

    #[test]
    fn subscript_keys_are_plain_string_literals() {
        assert_eq!(subscript_key("agents[\"w\"]").as_deref(), Some("w"));
        assert_eq!(subscript_key("self.a['w']").as_deref(), Some("w"));
        assert_eq!(subscript_key("a[k]"), None);
        assert_eq!(subscript_key("a[f\"{k}\"]"), None);
        assert_eq!(subscript_key("[\"w\"]"), None);
    }
}
