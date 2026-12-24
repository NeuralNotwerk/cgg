//! Elixir plugin — callable extraction.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::path::Path;
use tree_sitter::{Node, Tree};

/// The definitions whose `do` block an Elixir `alias`/`import`/
/// `require`/`use` written inside is scoped to. Any other macro's block
/// (`if`, a project's `on_ee do … end`) may splice its body into the
/// module, so an alias there stays the enclosing definition's.
const ELIXIR_IMPORT_SCOPE_CALLS: &[&str] = &[
    "defmodule",
    "def",
    "defp",
    "defmacro",
    "defmacrop",
    "defimpl",
    "defprotocol",
    "test",
];

/// The span an Elixir `alias`/`import`/`require`/`use` at `node` is in
/// scope in: the `do` block of the nearest enclosing definition
/// ([`ELIXIR_IMPORT_SCOPE_CALLS`]) or `fn`.
fn elixir_import_scope(node: Node, source: &[u8]) -> Option<(u32, u32)> {
    let mut cur = node.parent();
    while let Some(n) = cur {
        let scoped = match n.kind() {
            "anonymous_function" => true,
            "do_block" => n
                .parent()
                .filter(|c| c.kind() == "call")
                .and_then(|c| c.child(0))
                .and_then(|t| t.utf8_text(source).ok())
                .is_some_and(|t| ELIXIR_IMPORT_SCOPE_CALLS.contains(&t)),
            _ => false,
        };
        if scoped {
            return Some((n.start_byte() as u32, n.end_byte() as u32));
        }
        cur = n.parent();
    }
    None
}

#[derive(Debug)]
pub struct ElixirPlugin;

impl LanguagePlugin for ElixirPlugin {
    fn id(&self) -> &'static str {
        "elixir"
    }
    fn extensions(&self) -> &'static [&'static str] {
        // Templates are rewritten to Elixir first (`crate::eex`).
        &[".ex", ".exs", ".eex", ".heex", ".leex"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &["elixir"]
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            value_refs: true,
            ..Default::default()
        }
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_elixir::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "elixir");
        let mut w = ElixirWalker {
            ctx: *ctx,
            source,
            facts: &mut facts,
            scope: Vec::new(),
            suppress_call_at: None,
            pending_impl: false,
            impl_name: None,
            module_bases: Vec::new(),
        };
        w.walk(tree.root_node());
        mark_quoted_calls(&mut facts, tree.root_node(), source);
        let routes =
            super::phoenix_routes::read(tree.root_node(), source, &facts.imports);
        facts.view_refs.extend(routes);
        facts
    }
}

/// A bare call written inside a `quote` runs in whichever module the
/// macro's expansion lands in, not the module defining the macro: mark it
/// `loose_self`, so the module scoping keeps another module's function as
/// a guess rather than refusing it.
fn mark_quoted_calls(facts: &mut FileFacts, root: Node, source: &[u8]) {
    let mut spans: Vec<(u32, u32)> = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.kind() == "call"
            && n.child_by_field_name("target").is_some_and(|t| {
                t.kind() == "identifier" && t.utf8_text(source) == Ok("quote")
            })
        {
            spans.push((n.start_byte() as u32, n.end_byte() as u32));
            continue;
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    if spans.is_empty() {
        return;
    }
    for r in facts.references.iter_mut() {
        if r.receiver_hint.is_empty()
            && spans
                .iter()
                .any(|&(s, e)| s <= r.site_byte && r.site_byte < e)
        {
            r.loose_self = true;
        }
    }
}

/// Module attributes that hold types (typespecs, behaviour callback
/// heads): every call-shaped node in them is a type, never a call.
const ELIXIR_TYPE_ATTRIBUTES: &[&str] = &[
    "spec",
    "callback",
    "macrocallback",
    "optional_callbacks",
    "type",
    "typep",
    "opaque",
];

/// [`RefRecord::context`] of a call `use M` stands for, until
/// [`settle_uses`] clears it.
const USE_CONTEXT: &str = "elixir-use";

/// Keep the calls `use M` stands for only where the tree declares them:
/// most uses name a library, whose macro is no missing call. The atom form
/// also needs an `apply` in the body of `M.__using__`, which is what turns
/// the atom into a call.
pub fn settle_uses(all_facts: &mut [FileFacts]) {
    let is_use = |r: &RefRecord| r.context == USE_CONTEXT;
    let elixir = |f: &&FileFacts| f.language == "elixir";
    // The full name of the module a use names, through the file's aliases.
    for f in all_facts.iter_mut().filter(|f| f.language == "elixir") {
        let aliases: std::collections::HashMap<String, String> = f
            .imports
            .iter()
            .filter(|i| i.kind == "alias")
            .map(|i| {
                let last = i.path.rsplit('.').next().unwrap_or(&i.path);
                let name = if i.alias.is_empty() { last } else { &i.alias };
                (name.to_string(), i.path.clone())
            })
            .collect();
        for r in f.references.iter_mut().filter(|r| is_use(r)) {
            let (head, rest) = r.receiver_hint.split_once('.').unzip();
            let head = head.unwrap_or(&r.receiver_hint);
            if let Some(path) = aliases.get(head) {
                r.receiver_hint = match rest {
                    Some(rest) => format!("{path}.{rest}"),
                    None => path.clone(),
                };
            }
        }
    }
    let wanted: std::collections::HashSet<String> = all_facts
        .iter()
        .filter(elixir)
        .flat_map(|f| f.references.iter().filter(|r| is_use(r)))
        .map(|r| format!("{}::{}", r.receiver_hint, r.name))
        .collect();
    if wanted.is_empty() {
        return;
    }
    let mut declared: std::collections::HashSet<String> = Default::default();
    let mut applies: std::collections::HashSet<String> = Default::default();
    for f in all_facts.iter().filter(elixir) {
        for d in &f.definitions {
            let Some(module) = d
                .qualified_name
                .strip_suffix(d.simple_name.as_str())
                .and_then(|m| m.strip_suffix("::"))
            else {
                continue;
            };
            if d.simple_name == "__using__"
                && f.references.iter().any(|r| {
                    r.name == "apply" && (d.start_byte..d.end_byte).contains(&r.site_byte)
                })
            {
                applies.insert(module.to_string());
            }
            if wanted.contains(&d.qualified_name) {
                declared.insert(d.qualified_name.clone());
            }
        }
    }
    for f in all_facts.iter_mut().filter(|f| f.language == "elixir") {
        f.references.retain_mut(|r| {
            if !is_use(r) {
                return true;
            }
            r.context.clear();
            declared.contains(&format!("{}::{}", r.receiver_hint, r.name))
                && (r.name == "__using__" || applies.contains(&r.receiver_hint))
        });
    }
}

struct ElixirWalker<'a> {
    source: &'a [u8],
    /// Per-run extraction switches; see `crate::ExtractCtx`.
    ctx: crate::ExtractCtx<'a>,
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// Per entry of `scope`: the modules it `use`s or declares a
    /// `@behaviour` of, and the definitions written directly in it. On
    /// leaving the module each of those definitions carries the list as
    /// its `base_types`, so a framework row can name the contract
    /// (`use Oban.Worker` → `perform`) instead of a bare name that every
    /// module may define.
    module_bases: Vec<(Vec<String>, Vec<usize>)>,
    /// Start offset of the head of the `def` currently being walked, if
    /// any. A `call` node beginning exactly there is the definition's
    /// own head re-read as a call, not a call site.
    suppress_call_at: Option<usize>,
    /// An `@impl` was written since the last definition: the next one
    /// implements a callback of a behaviour the module adopts.
    pending_impl: bool,
    /// The name of the last definition `@impl` marked: its later clauses
    /// are the same callback.
    impl_name: Option<String>,
}

impl<'a> ElixirWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }
    fn qn(&self, simple: &str) -> String {
        if self.scope.is_empty() {
            simple.to_string()
        } else {
            format!("{}::{simple}", self.scope.join("::"))
        }
    }

    /// The full name of the module being walked (`Outer.Inner`); empty
    /// outside any module.
    fn module_full(&self) -> String {
        self.scope.join(".")
    }

    /// `__MODULE__` / `__MODULE__.Sub` written as a module, expanded.
    fn expand_module(&self, written: &str) -> String {
        match written.strip_prefix("__MODULE__") {
            Some(rest) if !self.scope.is_empty() => {
                format!("{}{rest}", self.module_full())
            }
            _ => written.to_string(),
        }
    }

    /// The module and function a remote call or capture operand names:
    /// `MyApp.Accounts.get` → (`MyApp.Accounts`, `get`), `:ets.new` →
    /// (`:ets`, `new`), `__MODULE__.f` → (the current module, `f`).
    /// `None` when the receiver is not written as a module (a variable,
    /// a call's result, a map field).
    fn remote_target(&self, call: Node) -> Option<(String, String)> {
        let target = call.child_by_field_name("target")?;
        if target.kind() != "dot" {
            return None;
        }
        let left = target.child_by_field_name("left")?;
        let right = target.child_by_field_name("right")?;
        if right.kind() != "identifier" {
            return None;
        }
        let fun = self.text(right).to_string();
        let written: String = self.text(left).split_whitespace().collect();
        let module = match left.kind() {
            "alias" => written,
            "atom" if written.starts_with(':') && !written.contains('"') => written,
            "identifier" | "dot"
                if written.starts_with("__MODULE__")
                    && written
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.') =>
            {
                if self.scope.is_empty() {
                    return None;
                }
                self.expand_module(&written)
            }
            _ => return None,
        };
        (!module.is_empty() && !fun.is_empty()).then_some((module, fun))
    }

    /// `alias A.B`, `alias A.B, as: C`, `alias A.{B, C}`: one `alias`
    /// import per name introduced, its path the full module.
    fn record_alias(&mut self, node: Node) {
        let Some(args) = node.child(1) else {
            return;
        };
        let text: String = self.text(args).to_string();
        let site_line = (node.start_position().row as u32) + 1;
        let site_byte = node.start_byte() as u32;
        let is_module = |m: &str| {
            !m.is_empty()
                && m.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        };
        let mut out: Vec<(String, String)> = Vec::new();
        if let Some((prefix, rest)) = text.split_once(".{") {
            let prefix = self.expand_module(prefix.trim());
            let inner = rest.split('}').next().unwrap_or("");
            for item in inner.split(',') {
                let item: String = item.split_whitespace().collect();
                if is_module(&item) && is_module(&prefix) {
                    let last = item.rsplit('.').next().unwrap_or(&item).to_string();
                    out.push((last, format!("{prefix}.{item}")));
                }
            }
        } else {
            let mut parts = text.splitn(2, ',');
            let module = self.expand_module(parts.next().unwrap_or("").trim());
            if !is_module(&module) {
                return;
            }
            let alias = parts
                .next()
                .and_then(|opts| opts.split_once("as:"))
                .map(|(_, a)| a.split(',').next().unwrap_or("").trim().to_string())
                .filter(|a| is_module(a))
                .unwrap_or_else(|| {
                    module.rsplit('.').next().unwrap_or(&module).to_string()
                });
            out.push((alias, module));
        }
        // `alias`, `import`, `require` and `use` are lexical: in scope in
        // the `do` block (module, function, `if`, …) or `fn` they are
        // written in, from there on down.
        let scope = elixir_import_scope(node, self.source);
        for (alias, path) in out {
            self.facts.imports.push(ImportRecord {
                scope,
                kind: "alias".into(),
                path,
                alias,
                site_line,
                site_byte,
            });
        }
    }

    fn walk(&mut self, node: Node) {
        // `&f/1`, `&Mod.f/2`: a function capture names `f` of that arity
        // without calling it — a value reference, resolved as the call it
        // stands for. Its operand `Mod.f` parses as a call with no
        // arguments, which is not a call to `f/0`, so it is never walked.
        if node.kind() == "unary_operator"
            && let Some((target, arity)) = capture_target(node, self.source)
        {
            if self.ctx.reference_sites {
                let (name, receiver_hint, path_receiver) =
                    match self.remote_target(target) {
                        Some((module, fun)) => (fun, module, true),
                        None => (self.text(target).to_string(), String::new(), false),
                    };
                self.facts.references.push(RefRecord {
                    property_read: false,
                    name,
                    receiver_hint,
                    site_line: (target.start_position().row as u32) + 1,
                    site_byte: target.start_byte() as u32,
                    arity: Some(arity),
                    value_ref: true,
                    path_receiver,
                    ..Default::default()
                });
            }
            return;
        }
        // A module attribute (`@doc "…"`, `@timeout 5_000`,
        // `@spec run(t) :: t`) is a declaration: its name is not a call.
        // Typespecs and callback heads (`@spec`, `@callback`, `@type`, …)
        // are types throughout, so nothing in them is a call either;
        // other attributes' values (`@timeout compute()`) are walked.
        if node.kind() == "unary_operator"
            && node.child(0).is_some_and(|op| self.text(op) == "@")
            && let Some(operand) = node
                .child_by_field_name("operand")
                .or_else(|| node.named_child(0))
            && operand.kind() == "call"
        {
            let head = operand.child(0).map(|c| self.text(c)).unwrap_or("");
            if ELIXIR_TYPE_ATTRIBUTES.contains(&head) {
                return;
            }
            if head == "impl" {
                self.pending_impl = true;
                return;
            }
            if head != "behaviour" && head != "behavior" {
                if let Some(args) = operand.child(1) {
                    self.walk(args);
                }
                return;
            }
        }
        if node.kind() == "call" {
            // Get the first child which should be the function name
            let func_name = node
                .child(0)
                .map(|c| self.text(c).to_string())
                .unwrap_or_default();

            match func_name.as_str() {
                "defmodule" => {
                    if let Some(module_name) = self.extract_defmodule_name(node) {
                        let module_name = self.expand_module(&module_name);
                        self.scope.push(module_name);
                        // The module's full name (nested modules join with
                        // `.`), with the scope as the qualified names
                        // spell it.
                        self.facts.imports.push(ImportRecord {
                            scope: None,
                            kind: "elixir-module".into(),
                            path: self.module_full(),
                            alias: self.scope.join("::"),
                            site_line: (node.start_position().row as u32) + 1,
                            site_byte: node.start_byte() as u32,
                        });
                        self.module_bases.push((Vec::new(), Vec::new()));
                        self.walk_children(node);
                        if let Some((bases, defs)) = self.module_bases.pop()
                            && !bases.is_empty()
                        {
                            for i in defs {
                                if let Some(d) = self.facts.definitions.get_mut(i) {
                                    d.base_types = bases.clone();
                                }
                            }
                        }
                        self.scope.pop();
                    } else {
                        self.walk_children(node);
                    }
                    return;
                }
                "def" | "defp" | "defmacro" | "defmacrop" | "defdelegate"
                | "defguard" | "defguardp" => {
                    self.record_function(node);
                    // `def run(x) do … end` parses its head, `run(x)`,
                    // as a nested `call` node. Walking it like any
                    // other call made every parenthesised definition
                    // emit a call to itself: 730 of phoenix's 2982
                    // Elixir edges — 24% — were these phantom
                    // self-loops, and each one also made its function
                    // look reachable to `--dead-code`.
                    //
                    // The head is suppressed by start offset rather
                    // than by skipping the subtree, because the head
                    // can be `run(x \\ default()) when guard(x)`,
                    // whose default arguments and guards are real
                    // call sites that start later than the head does.
                    let prev = self.suppress_call_at;
                    self.suppress_call_at = node.child(1).map(|h| h.start_byte());
                    self.walk_children(node);
                    self.suppress_call_at = prev;
                    return;
                }
                "alias" => {
                    self.record_alias(node);
                    self.walk_children(node);
                    return;
                }
                "import" | "use" | "require" => {
                    if let Some(module) = self.record_import(node, &func_name)
                        && func_name == "use"
                    {
                        self.record_use(node, &module);
                        self.push_base(module);
                    }
                    self.walk_children(node);
                    return;
                }
                // `@behaviour GenServer`: the module implements that
                // contract. An import (detection evidence) and a base.
                "behaviour" | "behavior"
                    if node.parent().is_some_and(|p| {
                        p.kind() == "unary_operator" && self.text(p).starts_with('@')
                    }) =>
                {
                    if let Some(module) = self.record_import(node, "behaviour") {
                        self.push_base(module);
                    }
                    return;
                }
                _ => {
                    self.record_call(node);
                    self.walk_children(node);
                    return;
                }
            }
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

    fn extract_defmodule_name(&self, node: Node) -> Option<String> {
        // defmodule name do ... end
        // The name is typically the second child (after "defmodule")
        node.child(1)
            .map(|n| self.text(n).to_string())
            .filter(|s| !s.is_empty())
    }

    fn record_function(&mut self, node: Node) {
        // def name(...) do ... end
        // The name is typically the second child (after "def")
        if let Some(name_node) = node.child(1) {
            // The head is the first argument of `def`: `foo`, `foo(a, b)`
            // or `foo(a) when a > 0`. Taking the whole argument list's
            // text named the one-line form `def g, do: f(1)` "g, do: f".
            let mut head = name_node;
            if head.kind() == "arguments"
                && let Some(first) = head.named_child(0)
            {
                head = first;
            }
            if head.kind() == "binary_operator"
                && let Some(left) = head.child_by_field_name("left")
            {
                head = left;
            }
            let head_text = self.text(head);
            let name = head_text
                .split(['(', ',', ' ', '\n'])
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            // `def unquote(name)(…)` inside a `quote`: a template whose
            // name the macro computes, not a function of this module.
            if name.is_empty() || name == "unquote" || name == "unquote_splicing" {
                return;
            }

            let impl_marked = if std::mem::take(&mut self.pending_impl) {
                self.impl_name = Some(name.clone());
                true
            } else if self.impl_name.as_deref() == Some(name.as_str()) {
                true
            } else {
                self.impl_name = None;
                false
            };
            let qn = self.qn(&name);
            let (sl, el) = (
                (node.start_position().row as u32) + 1,
                (node.end_position().row as u32) + 1,
            );
            if let Some((_, defs)) = self.module_bases.last_mut() {
                defs.push(self.facts.definitions.len());
            }
            self.facts.definitions.push(DefRecord {
                simple_name: name,
                qualified_name: qn,
                variant: DefVariant::FreeFunction,
                start_line: sl,
                end_line: el,
                start_byte: node.start_byte() as u32,
                end_byte: node.end_byte() as u32,
                signature_hint: super::extract_signature(self.text(node)),
                visibility: String::new(),
                // `@impl true` / `@impl Mod`: the override marker, so the
                // dead-code pass reads it as implementing a contract.
                attributes: if impl_marked {
                    vec!["override".to_string()]
                } else {
                    Vec::new()
                },
                ..Default::default()
            });
        }
    }

    /// `import`/`use`/`require Module` (and `@behaviour Module`): the
    /// module named by the first argument, never the options after it
    /// (`use Oban.Worker, queue: :mail` is `Oban.Worker`). Returns it.
    fn record_import(&mut self, node: Node, import_type: &str) -> Option<String> {
        let mut module_node = node.child(1)?;
        if module_node.kind() == "arguments" {
            module_node = module_node.named_child(0)?;
        }
        let written: String = self.text(module_node).split_whitespace().collect();
        let path = self
            .expand_module(written.trim_matches(|c| c == '\'' || c == '"'))
            .to_string();
        if path.is_empty() {
            return None;
        }
        self.facts.imports.push(ImportRecord {
            scope: elixir_import_scope(node, self.source),
            kind: import_type.to_string(),
            path: path.clone(),
            alias: String::new(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
        });
        Some(path)
    }

    /// `use M` expands `M.__using__/1`, and `use M, :atom` conventionally
    /// (Phoenix's `use MyAppWeb, :controller`) `M.atom/0` through it.
    /// Written as calls here; [`settle_uses`] keeps the ones the tree
    /// declares.
    fn record_use(&mut self, node: Node, module: &str) {
        let mut names = vec![("__using__".to_string(), 1)];
        let args = {
            let mut c = node.walk();
            node.named_children(&mut c)
                .find(|n| n.kind() == "arguments")
        };
        if let Some(which) = args.and_then(|a| a.named_child(1))
            && which.kind() == "atom"
        {
            let atom = self.text(which).trim_start_matches(':').to_string();
            names.push((atom, 0));
        }
        for (name, arity) in names {
            self.facts.references.push(RefRecord {
                name,
                receiver_hint: module.to_string(),
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
                arity: Some(arity),
                path_receiver: true,
                context: USE_CONTEXT.to_string(),
                ..Default::default()
            });
        }
    }

    /// A contract of the module being walked (`use X`, `@behaviour X`).
    fn push_base(&mut self, module: String) {
        if let Some((bases, _)) = self.module_bases.last_mut()
            && !bases.contains(&module)
        {
            bases.push(module);
        }
    }

    fn record_call(&mut self, node: Node) {
        if self.suppress_call_at == Some(node.start_byte()) {
            return;
        }
        if let Some(func_node) = node.child(0) {
            let name = self.text(func_node).to_string();
            if name.is_empty() || name.starts_with("def") {
                return;
            }

            let context = name.clone();
            // `Mod.f(…)`, `:ets.new(…)`, `__MODULE__.f(…)`: a call into the
            // module the receiver names, written as a path.
            let (name, receiver_hint, path_receiver) = match self.remote_target(node) {
                Some((module, fun)) => (fun, module, true),
                None => {
                    let receiver_hint = if name.contains('.') {
                        let parts: Vec<&str> = name.split('.').collect();
                        if parts.len() == 2 {
                            parts[0].to_string()
                        } else {
                            String::new()
                        }
                    } else {
                        String::new()
                    };
                    (name, receiver_hint, false)
                }
            };

            self.facts.references.push(RefRecord {
                property_read: false,
                name,
                receiver_hint,
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
                arity: Some(call_arity(node)),
                path_receiver,
                ..Default::default()
            });
            self.record_registrar(node, &context);
        }
    }

    /// Route macros — the Phoenix/Plug hand-off.
    ///
    /// Phoenix declares its whole HTTP surface with calls whose
    /// *arguments* name the handler: `get "/", PageController, :home`,
    /// `live "/dash", DashLive`, `forward "/api", to: MyApp.Router`.
    /// The shared registrar pass cannot read them on its own — Elixir
    /// spells a module as an `alias` node and an action as an `atom`,
    /// neither of which is a reference kind any other grammar has — so
    /// this adds the Elixir spellings on top of it.
    ///
    /// Gated on a leading string literal as well as on the verb, so
    /// `Map.get(m, :key)`, whose verb is also a registered one,
    /// contributes nothing. As everywhere else in this pass the records
    /// are inert until a framework rule claims them.
    fn record_registrar(&mut self, node: Node, context: &str) {
        if !self
            .ctx
            .is_registrar_verb(super::registrar::last_segment(context))
        {
            return;
        }
        // The path is the gate, not an extra. Every Elixir route macro
        // names it *first*, and requiring that costs nothing while
        // keeping the pass off ordinary code that happens to share a
        // verb: `Map.get(m, :key)` has no string at all, and
        // `Map.put(params, :url, "https://…")` has one in the wrong
        // slot. Measured on plausible, accepting a string anywhere in
        // the call turned that second form into two "routes" bound to a
        // function named `url`.
        // A call right of `|>` takes the piped value as its first
        // argument, so its leading string is its second: `params |>
        // Map.put("url", u)` and a test's `conn |> get("/x")` are no route
        // declarations, which are never piped.
        if is_piped_call(node) {
            return;
        }
        let Some(args) = super::registrar::arguments_of(node) else {
            return;
        };
        let mut cursor = args.walk();
        if args.named_children(&mut cursor).next().map(|n| n.kind()) != Some("string") {
            return;
        }
        let route = super::registrar::route_of(node, self.source);
        if route.is_empty() {
            return;
        }
        let extra = super::registrar::capture(&self.ctx, node, self.source, context);
        extra.into_facts(self.facts);

        let mut cursor = args.walk();
        let mut owner: Option<String> = None;
        for arg in args.named_children(&mut cursor) {
            self.registrar_arg(arg, context, &route, &mut owner, 0);
        }
        self.extract_inline_handler(node, context, &route);
    }

    /// One argument slot of a route macro.
    ///
    /// `owner` carries the last module seen in the same call, because
    /// the Phoenix target is a *pair* — `PageController, :home` — and
    /// pairing them here rather than emitting two unrelated names is
    /// what lets a rule bind the right `index` in a project with a
    /// dozen of them. The bare action is emitted too: it binds when the
    /// name is unique, and the shared name index drops it rather than
    /// guessing when it is not.
    fn registrar_arg(
        &mut self,
        arg: Node,
        context: &str,
        route: &str,
        owner: &mut Option<String>,
        depth: u8,
    ) {
        if depth > 3 {
            return;
        }
        let line = (arg.start_position().row as u32) + 1;
        let byte = arg.start_byte() as u32;
        match arg.kind() {
            // `PageController`, `MyAppWeb.PageController`, `DashLive`.
            "alias" => {
                let name = super::registrar::last_segment(self.text(arg)).to_string();
                if name.is_empty() {
                    return;
                }
                *owner = Some(name.clone());
                self.push_registrar_ref(
                    name,
                    cgg_core::VALUE_REF_HINT,
                    line,
                    byte,
                    context,
                    route,
                );
            }
            // `live "/x", DashLive, :edit`: the atom is the LiveView's
            // `live_action` assign, which names no function.
            "atom" if super::registrar::last_segment(context) == "live" => {}
            // `:home` — the action on the module named just before it.
            "atom" => {
                let action = self.text(arg).trim_start_matches(':').to_string();
                if !is_function_name(&action) {
                    return;
                }
                if let Some(o) = owner.clone() {
                    self.push_registrar_ref(
                        format!("{o}::{action}"),
                        cgg_core::STRING_REF_HINT,
                        line,
                        byte,
                        context,
                        route,
                    );
                }
                self.push_registrar_ref(
                    action,
                    cgg_core::VALUE_REF_HINT,
                    line,
                    byte,
                    context,
                    route,
                );
            }
            // A bare local function name handed to the macro.
            "identifier" => {
                let name = self.text(arg).to_string();
                if !is_function_name(&name) {
                    return;
                }
                self.push_registrar_ref(
                    name,
                    cgg_core::VALUE_REF_HINT,
                    line,
                    byte,
                    context,
                    route,
                );
            }
            // `&MyMod.handler/2` — the captured function is the handler.
            "dot" => {
                let text = self.text(arg).to_string();
                let name = super::registrar::last_segment(&text).to_string();
                if !is_function_name(&name) {
                    return;
                }
                let module = text
                    .strip_suffix(&name)
                    .map(|m| super::registrar::last_segment(m.trim_end_matches('.')))
                    .filter(|m| !m.is_empty())
                    .map(|m| m.to_string());
                if let Some(m) = module {
                    self.push_registrar_ref(
                        format!("{m}::{name}"),
                        cgg_core::STRING_REF_HINT,
                        line,
                        byte,
                        context,
                        route,
                    );
                }
                self.push_registrar_ref(
                    name,
                    cgg_core::VALUE_REF_HINT,
                    line,
                    byte,
                    context,
                    route,
                );
            }
            // Route options: only `to:` names a handler (`forward "/api",
            // to: MyApp.Router`); `as: :site`, `private:`, `assigns:`,
            // `metadata:` and the rest are data, whose atoms name no
            // function.
            "keywords" => {
                let mut c = arg.walk();
                let pairs: Vec<Node> = arg.named_children(&mut c).collect();
                for pair in pairs {
                    let key = pair
                        .child_by_field_name("key")
                        .or_else(|| pair.named_child(0))
                        .map(|k| self.text(k).trim().trim_end_matches(':').trim())
                        .unwrap_or("");
                    if key != "to" {
                        continue;
                    }
                    if let Some(value) = pair
                        .child_by_field_name("value")
                        .or_else(|| pair.named_child(1))
                    {
                        self.registrar_arg(value, context, route, owner, depth + 1);
                    }
                }
            }
            // Containers the target hides in: `&Mod.fun/2`, a list of
            // plugs.
            "pair" | "unary_operator" | "binary_operator" | "list" | "tuple" => {
                let mut c = arg.walk();
                let children: Vec<Node> = arg.named_children(&mut c).collect();
                for child in children {
                    self.registrar_arg(child, context, route, owner, depth + 1);
                }
            }
            // Only the callee of a nested call — its own arguments
            // belong to it, and the walker visits them on their turn.
            "call" => {
                if let Some(target) = arg.child_by_field_name("target") {
                    self.registrar_arg(target, context, route, owner, depth + 1);
                }
            }
            _ => {}
        }
    }

    fn push_registrar_ref(
        &mut self,
        name: String,
        hint: &str,
        line: u32,
        byte: u32,
        context: &str,
        route: &str,
    ) {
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
            name,
            receiver_hint: hint.to_string(),
            site_line: line,
            site_byte: byte,
            context: context.to_string(),
            route: route.to_string(),
            kwargs: Vec::new(),
            arity: None,
            value_ref: false,
            constructs: false,
            paren_less: false,
            typed_receiver: false,
            weak_receiver_type: false,
            retyped_receiver: false,
            receiver_module: None,
            name_arg: String::new(),
            slot: String::new(),
            kotlin: None,
        });
    }

    /// Name the `do … end` body of a route macro so it can be a handler.
    ///
    /// `Plug.Router` writes its entire HTTP surface as `get "/x" do …
    /// end`: the body is an anonymous block, so there is no callable
    /// for an entry rule to point at and the framework enumerates
    /// nothing. Mirrors ruby.rs's Sinatra case and is gated the same
    /// way — registrar verb plus a leading string literal — so an
    /// ordinary `test "works" do … end` mints nothing.
    ///
    /// The path must be the call's *only* argument. `scope "/", MyAppWeb
    /// do … end` clears every other gate — `scope` is a registrar verb,
    /// its first argument is a path — but its block is a container full
    /// of route macros, not a handler, and naming it would invent a
    /// callable that owns every route declared inside it.
    fn extract_inline_handler(&mut self, node: Node, context: &str, route: &str) {
        let only_the_path = super::registrar::arguments_of(node).is_some_and(|args| {
            let mut c = args.walk();
            args.named_children(&mut c).count() == 1
        });
        if !only_the_path {
            return;
        }
        let mut cursor = node.walk();
        let blocks: Vec<Node> = node
            .named_children(&mut cursor)
            .filter(|c| c.kind() == "do_block")
            .collect();
        for block in blocks {
            let line = (block.start_position().row as u32) + 1;
            let simple = format!("handler_at_{line}");
            let qn = self.qn(&simple);
            self.facts.definitions.push(DefRecord {
                simple_name: simple.clone(),
                qualified_name: qn,
                variant: DefVariant::NamedClosure,
                start_line: line,
                end_line: (block.end_position().row as u32) + 1,
                start_byte: block.start_byte() as u32,
                end_byte: block.end_byte() as u32,
                signature_hint: super::extract_signature(self.text(block)),
                visibility: String::new(),
                attributes: vec!["synthetic".to_string()],
                ..Default::default()
            });
            self.push_registrar_ref(
                simple,
                cgg_core::VALUE_REF_HINT,
                line,
                block.start_byte() as u32,
                context,
                route,
            );
        }
    }
}

/// Whether an atom or identifier could name an Elixir function.
///
/// `?` and `!` are kept: `:valid?` is the real name of the definition a
/// rule would have to bind to, and trimming them would make it miss.
/// The function a capture `&name/arity` names — the bare identifier or the
/// argument-less `Mod.fun` call node — and its arity. `None` for any
/// other `&` (`&(&1 + 1)`, `&Mod.fun(&1)`).
fn capture_target<'t>(node: Node<'t>, source: &[u8]) -> Option<(Node<'t>, u32)> {
    if node.child_by_field_name("operator").map(|o| o.kind()) != Some("&")
        && node.child(0).map(|o| o.kind()) != Some("&")
    {
        return None;
    }
    let op = node.child_by_field_name("operand")?;
    if op.kind() != "binary_operator"
        || op.child_by_field_name("operator").map(|o| o.kind()) != Some("/")
    {
        return None;
    }
    let left = op.child_by_field_name("left")?;
    let right = op.child_by_field_name("right")?;
    if right.kind() != "integer" {
        return None;
    }
    let arity: u32 = right.utf8_text(source).ok()?.trim().parse().ok()?;
    match left.kind() {
        "identifier" => Some((left, arity)),
        "call"
            if left.child_by_field_name("target").map(|t| t.kind()) == Some("dot")
                && !left
                    .named_children(&mut left.walk())
                    .any(|c| c.kind() == "arguments") =>
        {
            Some((left, arity))
        }
        _ => None,
    }
}

fn is_function_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '?' | '!'))
        && s.chars().any(|c| c.is_alphanumeric())
}

/// The arity an Elixir call reaches: its arguments, one for a `do` block,
/// plus one when it is the right-hand side of a pipe (`x |> f(a)` calls
/// `f/2`).
fn call_arity(call: Node) -> u32 {
    let mut n = 0;
    let mut c = call.walk();
    for child in call.named_children(&mut c) {
        match child.kind() {
            "arguments" => n += child.named_child_count() as u32,
            // `lock key do … end` passes the block as a last keyword
            // argument: `lock/2`.
            "do_block" => n += 1,
            _ => {}
        }
    }
    let piped = call.parent().is_some_and(|p| {
        p.kind() == "binary_operator"
            && p.child_by_field_name("operator")
                .is_some_and(|o| o.kind() == "|>")
            && p.child_by_field_name("right").map(|r| r.id()) == Some(call.id())
    });
    n + u32::from(piped)
}

/// A call written right of `|>`, which receives the piped value as its
/// first argument.
fn is_piped_call(call: Node) -> bool {
    call.parent().is_some_and(|p| {
        p.kind() == "binary_operator"
            && p.child_by_field_name("operator")
                .is_some_and(|o| o.kind() == "|>")
            && p.child_by_field_name("right").map(|r| r.id()) == Some(call.id())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_elixir::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        ElixirPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.ex"),
            &tree,
            src.as_bytes(),
        )
    }

    /// Typespecs and callback heads are types, not calls, and a module
    /// attribute's name is never a call; its value still is. `@impl`
    /// marks the callback clauses that follow it.
    #[test]
    fn module_attributes_are_declarations_not_calls() {
        let src = "defmodule A do\n  @callback run(term) :: :ok\n  \
                   @spec change(t) :: t\n  @type t :: String.t()\n  \
                   @doc \"x\"\n  @timeout compute()\n  \
                   @impl true\n  def init(a), do: a\n  def init(b, c), do: b\n  \
                   def other(x), do: x\nend\n";
        let f = extract(src);
        let names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        for absent in ["run", "change", "t", "doc", "timeout", "impl"] {
            assert!(!names.contains(&absent), "`{absent}` recorded: {names:?}");
        }
        assert!(names.contains(&"compute"), "{names:?}");
        let marked: Vec<(&str, bool)> = f
            .definitions
            .iter()
            .map(|d| {
                (
                    d.simple_name.as_str(),
                    d.attributes.iter().any(|a| a == "override"),
                )
            })
            .collect();
        assert_eq!(marked, [("init", true), ("init", true), ("other", false)]);
    }

    #[test]
    fn function_captures_are_value_refs_with_their_arity() {
        let src = "defmodule A do\n  def run(xs) do\n    Enum.map(xs, &f/1)\n    Enum.map(xs, &B.g/2)\n    Enum.map(xs, &(&1 + 1))\n  end\nend\n";
        let mut p = Parser::new();
        p.set_language(&tree_sitter_elixir::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        let f = ElixirPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(true),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.ex"),
            &tree,
            src.as_bytes(),
        );
        let caps: Vec<(&str, &str, Option<u32>)> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str(), r.arity))
            .collect();
        assert_eq!(caps, vec![("f", "", Some(1)), ("g", "B", Some(2))]);
        // The capture's operand `B.g` is not a call of `g/0`.
        assert!(
            !f.references
                .iter()
                .any(|r| r.name == "B.g" && r.arity == Some(0))
        );
        // Without reference sites nothing is recorded for a capture.
        assert!(
            !extract(src)
                .references
                .iter()
                .any(|r| r.value_ref || r.name == "f")
        );
    }

    #[test]
    fn one_line_and_guarded_defs_are_named_and_calls_carry_arity() {
        let f = extract(
            "defmodule M do\n  def g, do: f(1)\n  def h(a) when a > 0, do: a |> f(2)\nend\n",
        );
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert!(names.contains(&"g") && names.contains(&"h"), "{names:?}");
        let arities: Vec<Option<u32>> = f
            .references
            .iter()
            .filter(|r| r.name == "f")
            .map(|r| r.arity)
            .collect();
        // `f(1)` is f/1; `a |> f(2)` is f/2.
        assert_eq!(arities, vec![Some(1), Some(2)]);
    }

    #[test]
    fn remote_calls_name_their_module_and_aliases_are_expanded() {
        let src = "defmodule Outer do\n  alias MyApp.Accounts\n  alias MyApp.Accounts.Cache, as: C\n  alias MyApp.{Repo, Other.Deep}\n  def run(x) do\n    Accounts.get(x)\n    MyApp.Accounts.list()\n    __MODULE__.helper(x)\n    :ets.new(:t, [])\n    conn.assigns()\n  end\nend\n";
        let f = extract(src);
        let calls: Vec<(&str, &str, bool)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str(), r.path_receiver))
            .collect();
        for want in [
            ("get", "Accounts", true),
            ("list", "MyApp.Accounts", true),
            ("helper", "Outer", true),
            ("new", ":ets", true),
        ] {
            assert!(calls.contains(&want), "{want:?} not in {calls:?}");
        }
        // A receiver that is a value is not a module path.
        assert!(
            calls.contains(&("conn.assigns", "conn", false)),
            "{calls:?}"
        );
        let aliases: Vec<(&str, &str)> = f
            .imports
            .iter()
            .filter(|i| i.kind == "alias")
            .map(|i| (i.alias.as_str(), i.path.as_str()))
            .collect();
        assert_eq!(
            aliases,
            vec![
                ("Accounts", "MyApp.Accounts"),
                ("C", "MyApp.Accounts.Cache"),
                ("Repo", "MyApp.Repo"),
                ("Deep", "MyApp.Other.Deep"),
            ]
        );
        assert!(
            f.imports
                .iter()
                .any(|i| i.kind == "elixir-module" && i.path == "Outer")
        );
    }

    #[test]
    fn nested_modules_are_recorded_by_full_name() {
        let f =
            extract("defmodule A.B do\n  defmodule C do\n    def f, do: 1\n  end\nend\n");
        let mods: Vec<(&str, &str)> = f
            .imports
            .iter()
            .filter(|i| i.kind == "elixir-module")
            .map(|i| (i.path.as_str(), i.alias.as_str()))
            .collect();
        assert_eq!(mods, vec![("A.B", "A.B"), ("A.B.C", "A.B::C")]);
    }

    /// A11: the `def unquote(name)(…)` template inside a macro's `quote`
    /// is not a function of the macro's module (it was, with a self-edge
    /// from its body's `unquote(name)`); a literal-named def still is,
    /// and so is a `defdelegate`.
    #[test]
    fn unquoted_def_names_are_not_definitions() {
        let src = "defmodule G do\n  defmacro defgetter(name) do\n    quote do\n      def unquote(name)(), do: unquote(name)\n    end\n  end\n  defdelegate fetch(x), to: Other\n  def real, do: 1\nend\n";
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert_eq!(names, vec!["defgetter", "fetch", "real"]);
    }

    /// BACKLOG P1 (agent / Elixir): `use Mod, opts` imports `Mod`, not
    /// the option list; `@behaviour Mod` is an import too, and both are
    /// the bases of the module's own definitions (not a nested module's).
    #[test]
    fn use_with_options_and_behaviour_are_imports_and_bases() {
        let src = "defmodule MyApp.W do\n\
            \x20 use Oban.Worker, queue: :mail, max_attempts: 3\n\
            \x20 @behaviour MyApp.Hook\n\
            \x20 import Plug.Conn, only: [put_status: 2]\n\
            \x20 def perform(_job), do: :ok\n\
            \x20 defmodule Inner do\n\
            \x20   def run(x), do: x\n\
            \x20 end\n\
            end\n\
            defmodule MyApp.Plain do\n\
            \x20 def run(x), do: x\n\
            end\n";
        let f = extract(src);
        let imports: Vec<(&str, &str)> = f
            .imports
            .iter()
            .filter(|i| i.kind != "elixir-module")
            .map(|i| (i.kind.as_str(), i.path.as_str()))
            .collect();
        assert_eq!(
            imports,
            vec![
                ("use", "Oban.Worker"),
                ("behaviour", "MyApp.Hook"),
                ("import", "Plug.Conn"),
            ]
        );
        let bases = |qn: &str| {
            f.definitions
                .iter()
                .find(|d| d.qualified_name == qn)
                .map(|d| d.base_types.clone())
                .unwrap()
        };
        assert_eq!(bases("MyApp.W::perform"), vec!["Oban.Worker", "MyApp.Hook"]);
        let inner = f
            .definitions
            .iter()
            .find(|d| d.simple_name == "run" && d.qualified_name.contains("Inner"))
            .unwrap();
        assert!(inner.base_types.is_empty(), "{inner:?}");
        assert!(bases("MyApp.Plain::run").is_empty());
        assert!(!f.references.iter().any(|r| r.name == "behaviour"));
    }

    #[test]
    fn defmodule_and_functions() {
        let src = "defmodule MyModule do\n  def greet(name) do\n    IO.puts(\"Hello, #{name}\")\n  end\nend\n";
        let f = extract(src);
        assert!(!f.definitions.is_empty(), "Expected definitions, got none");
    }

    #[test]
    fn a_definition_head_is_not_a_call_to_itself() {
        // Regression: `def run(x) do … end` parses its head as a nested
        // `call`, and recording it produced a reference named `run` at
        // the definition site. Those resolved either to the function
        // itself (a self-loop) or to a same-named function in another
        // module (a bogus cross-file edge). 1404 of phoenix's edges —
        // just under half — were this artifact, and every one of them
        // also made its own function look reachable to `--dead-code`.
        let src = "defmodule M do\n  def run(x) do\n    :ok\n  end\nend\n";
        let f = extract(src);
        assert_eq!(f.definitions.len(), 1);
        assert!(
            !f.references.iter().any(|r| r.name == "run"),
            "definition head recorded as a call: {:?}",
            f.references.iter().map(|r| &r.name).collect::<Vec<_>>()
        );
    }

    #[test]
    fn calls_in_the_body_survive_head_suppression() {
        // The suppression is keyed on the head's start offset, so
        // anything starting later — the body, and guards — is untouched.
        let src = "defmodule M do\n  def run(x) when is_integer(x) do\n    helper(x)\n  end\n\n  def helper(y) do\n    y\n  end\nend\n";
        let f = extract(src);
        let names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(names.contains(&"helper"), "body call lost: {names:?}");
        assert!(names.contains(&"is_integer"), "guard call lost: {names:?}");
        assert!(!names.contains(&"run"), "head still recorded: {names:?}");
    }

    #[test]
    fn phoenix_route_macro_names_its_controller_and_action() {
        // `get "/", PageController, :home` is the whole Phoenix routing
        // vocabulary: the target is a module plus an action atom, in
        // argument position. Without these records neither half is
        // visible to a framework rule and every controller action reads
        // as unreachable.
        let src = "defmodule MyAppWeb.Router do\n  use Phoenix.Router\n\n  scope \"/\", MyAppWeb do\n    get \"/\", PageController, :home\n  end\nend\n";
        let f = extract(src);
        let reg: Vec<(&str, &str, &str)> = f
            .references
            .iter()
            .filter(|r| {
                r.receiver_hint == cgg_core::VALUE_REF_HINT
                    || r.receiver_hint == cgg_core::STRING_REF_HINT
            })
            .map(|r| (r.name.as_str(), r.context.as_str(), r.route.as_str()))
            .collect();
        assert!(
            reg.contains(&("PageController", "get", "/")),
            "module not captured: {reg:?}"
        );
        assert!(
            reg.contains(&("PageController::home", "get", "/")),
            "controller/action pair not captured: {reg:?}"
        );
        assert!(
            reg.contains(&("home", "get", "/")),
            "action not captured: {reg:?}"
        );
    }

    /// A LiveView's action atom and a route's options name no function,
    /// and a piped call is no route declaration; `to:` still names one.
    #[test]
    fn live_actions_route_options_and_piped_verbs_name_no_handler() {
        let src = "defmodule MyAppWeb.Router do\n  use Phoenix.Router\n  \
                   scope \"/\", MyAppWeb do\n    \
                   live \"/sites\", Sites, :index, as: :site\n    \
                   get \"/x\", PageController, :home, as: :page, private: %{a: :b}\n    \
                   forward \"/api\", to: Api.Router\n  end\n  \
                   def f(params, u), do: params |> Map.put(\"url\", u)\nend\n";
        let f = extract(src);
        let reg: Vec<(&str, &str)> = f
            .references
            .iter()
            .filter(|r| {
                r.receiver_hint == cgg_core::VALUE_REF_HINT
                    || r.receiver_hint == cgg_core::STRING_REF_HINT
            })
            .map(|r| (r.name.as_str(), r.context.as_str()))
            .collect();
        for absent in ["index", "Sites::index", "site", "page", "b", "u"] {
            assert!(
                !reg.iter().any(|(n, _)| *n == absent),
                "`{absent}`: {reg:?}"
            );
        }
        assert!(reg.contains(&("Sites", "live")), "{reg:?}");
        assert!(reg.contains(&("PageController::home", "get")), "{reg:?}");
        assert!(reg.contains(&("Router", "forward")), "{reg:?}");
        assert!(!reg.iter().any(|(_, c)| c.ends_with("put")), "{reg:?}");
    }

    #[test]
    fn plug_router_do_block_becomes_a_named_handler() {
        // `Plug.Router` puts the handler in an anonymous `do … end`
        // block, so there is no callable for an entry node to point at
        // until one is synthesized.
        let src = "defmodule MyApp.Router do\n  use Plug.Router\n\n  get \"/health\" do\n    send_resp(conn, 200, \"ok\")\n  end\nend\n";
        let f = extract(src);
        let d = f
            .definitions
            .iter()
            .find(|d| d.simple_name.starts_with("handler_at_"))
            .unwrap_or_else(|| {
                panic!(
                    "no synthesized handler: {:?}",
                    f.definitions
                        .iter()
                        .map(|d| &d.simple_name)
                        .collect::<Vec<_>>()
                )
            });
        assert_eq!(d.variant, DefVariant::NamedClosure);
        assert!(d.attributes.iter().any(|a| a == "synthetic"));
        assert!(
            f.references.iter().any(|r| r.name == d.simple_name
                && r.receiver_hint == cgg_core::VALUE_REF_HINT
                && r.route == "/health"),
            "handler not referenced from the route"
        );
    }

    #[test]
    fn a_verb_without_a_route_string_captures_nothing() {
        // `get` and `put` are registered verbs, and neither of these is
        // a route. The path in *first* position is what separates them:
        // accepting a string anywhere in the call made
        // `Map.put(params, :url, "https://…")` a route bound to a
        // function named `url` on the plausible tree.
        let src = "defmodule M do\n  def f(m, params) do\n    Map.get(m, :key)\n    Map.put(params, :url, \"https://example.com/\")\n  end\nend\n";
        let f = extract(src);
        assert!(
            !f.references.iter().any(|r| {
                r.receiver_hint == cgg_core::VALUE_REF_HINT
                    || r.receiver_hint == cgg_core::STRING_REF_HINT
            }),
            "captured a non-route: {:?}",
            f.references
                .iter()
                .map(|r| (&r.name, &r.receiver_hint))
                .collect::<Vec<_>>()
        );
        assert!(
            !f.definitions
                .iter()
                .any(|d| d.simple_name.starts_with("handler_at_")),
            "synthesized a handler for a plain block"
        );
    }

    #[test]
    fn a_scope_block_is_not_a_handler() {
        // `scope` is a registrar verb (Rails uses it) and its first
        // argument is a path, so every other gate passes — but its block
        // holds the route macros rather than a handler body. Naming it
        // would invent a callable owning every route inside it.
        let src = "defmodule R do\n  use Phoenix.Router\n\n  scope \"/\", MyAppWeb do\n    get \"/\", PageController, :home\n  end\nend\n";
        let f = extract(src);
        assert!(
            !f.definitions
                .iter()
                .any(|d| d.simple_name.starts_with("handler_at_")),
            "named a scope container: {:?}",
            f.definitions
                .iter()
                .map(|d| &d.simple_name)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn keyword_and_captured_targets_are_read() {
        // `to: Module` is how Plug and Rails-style macros name a target,
        // and `&Mod.fun/2` is Elixir's function capture. Written here
        // with `get`, which is a registered verb; `forward` becomes one
        // the moment a rule lists it.
        let src = "defmodule R do\n  use Plug.Router\n\n  get \"/api\", to: MyApp.ApiRouter\n  get \"/cap\", &MyMod.handler/2\nend\n";
        let f = extract(src);
        let names: Vec<&str> = f
            .references
            .iter()
            .filter(|r| {
                r.receiver_hint == cgg_core::VALUE_REF_HINT
                    || r.receiver_hint == cgg_core::STRING_REF_HINT
            })
            .map(|r| r.name.as_str())
            .collect();
        assert!(
            names.contains(&"ApiRouter"),
            "keyword target lost: {names:?}"
        );
        assert!(names.contains(&"handler"), "captured fn lost: {names:?}");
        assert!(
            names.contains(&"MyMod::handler"),
            "captured fn owner lost: {names:?}"
        );
    }

    #[test]
    fn genuine_recursion_is_still_a_call() {
        // The head is suppressed by offset, not by name, so a real
        // recursive call in the body is kept.
        let src = "defmodule M do\n  def loop(n) do\n    loop(n - 1)\n  end\nend\n";
        let f = extract(src);
        assert_eq!(
            f.references.iter().filter(|r| r.name == "loop").count(),
            1,
            "expected exactly the body's recursive call"
        );
    }
}
